use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::engine;
use crate::model::{
    AutonomyMode, BrainConfig, BrainRunRecord, BrainToolCallLog, Phase, PumpRole, RoomConfig,
    StagePreset,
};
use crate::safety::HardStop;
use crate::server::AppState;
use crate::store::Store;

pub const BRAIN_CONFIG_KEY: &str = "brain_config";

/// Concise, battle-tested 1-page Grower Playbook synthesized from the legacy crop-steering doctrine,
/// the Athena Irrigation Strategy / Pro Line Handbook, and real F1/F2 operating lessons.
pub fn default_playbook_md() -> String {
    r#"# Xylem Grower Playbook

## Law 1 — Never Starve the Plants
Weak feed EC or mild pH drift never kills plants in a single day; **drought does**.
Only 3 things justify halting irrigation:
1. Human turned the Room Master Switch OFF.
2. Physical hardware fault (wet leak sensor, welded-open valve, or verified empty tank float).
3. Active manual hold switch (tank refill/dosing — escalate if stuck ON > 35–45 min).

## Law 2 — Diagnose Before Steering (Strict Order)
Always work in this order before recommending or making any steering move:
1. **Interlocks, Holds & Tank Feed:** Is a hold switch stuck ON? Is the tank physically empty vs a drifting virtual level sensor?
2. **Hardware & Probes:** Check for flat/stuck traces, primary vs backup probe mismatch, channeling (runoff % spikes while VWC barely climbs), or a cross-zone under-drinker (< 40% of room median delivery).
3. **Climate:** VPD, leaf/air temp, humidity, and actual lights-on/off schedule.
4. **Steering:** Make small, slow, reversible moves and judge over a full photoperiod. Never trade a safety guard for a target number.

## Law 3 — Multi-Part Chemistry & Empty-Jug Forensics
- **ALWAYS call `get_ha_history` first** (6–24 h) on feed EC, feed pH, backup probes, and dosing pumps BEFORE diagnosing low EC or dosing anything.
- **Empty Bloom / Core Jug Rule:** If Core raised EC normally during batch fill and Bloom added `+0.0` (or vice versa), that jug is empty or air-locked. **NEVER blindly dose Core** (causes Ca/N toxicity). Keep watering on the weak batch, alert the grower to swap the empty jug, and dose *only* the missing part once verified.
- **Athena Pro Line Mixing Sequence:** Balance (potassium silicate, raises pH) goes FIRST and premixes before Core (calcium nitrate) to prevent precipitation. Separate Core and Bloom mixing. Never inject any chemical when recirculation pump watts `< mix_min_watts`.
- **Dual-Probe Cross-Check:** Compare primary vs backup pH/EC probes before dosing pH. If they diverge by **> 0.3 pH**, do NOT dose — alert the grower to clean/calibrate probes.
- **Finish / Fade Stage:** Lower feed EC and replacing Core with Fade are intentional in Finish (W8–9+).

## Law 4 — Athena P1 / P2 / P3 Matrix & Substrates
Formula: `shot_ml = media_litres * 1000 * (shot_pct / 100)`

| Stage | Mode | P1 Shot & Spacing | P2 Maintenance | P3 Cutoff | Target Overnight DB | Runoff | Pore EC |
|---|---|---|---|---|---|---|---|
| **Veg** | Vegetative | 2–3% · 15 min | Every 3–4% DB | 2 h | 15–20% | 10–15% | 3.0–5.0 |
| **Stretch (W1–3)** | Generative | 4–6% · 25 min | Off / minimal | 4–5 h | 30–45% | 1–5% | 5.0–8.0+ |
| **Bulk (W4–7)** | Vegetative | 3% · 20 min | Every 3–5% DB | 2–3 h | 15–25% | 8–15% | 3.5–6.0 |
| **Finish (W8–9+)** | Generative / Fade | 3–4% · 25 min | Off | 4–5 h | 30–45% | 1–7% | Taper / Fade |

- **Rockwool (8.3 L slabs):** Field capacity ~50–65% VWC; tolerates 25–45% relative overnight dryback. Watch for channeling/dry core. Late flower RH 45–55% (max 58%).
- **Coco:** Smaller, more frequent shots; keep overnight drybacks around 15–30%.

## Law 5 — Symptom → Diagnosis Quick Table
- **High EC spike right after morning P1 #1:** Often a salt front passing the probe — wait for 2 P1 shots before cutting EC.
- **Runoff high while VWC barely climbs:** Channeling / hydrophobic dry core — shorten shot size or tighten spacing.
- **One row < 40% of sibling median:** Clogged dripper/filter, kinked line, or stuck-closed valve.
- **Hold switch ON > 35 min with idle doser:** Zombie hold from aborted script — verify pumps are idle before clearing.
- **Sump pump drawing power > 30 min continuously:** Stuck float switch or failed check valve — alert immediately.
- **Virtual tank % disagrees with physical float:** Trust the physical float switch (`binary_sensor`), not pump-runtime estimates.

## Law 6 — Tool & Autonomy Discipline
- Read the room dossier and HA Recorder history before taking or proposing any action.
- Cite exact entity IDs, readings, and timestamps in your diagnosis.
- Keep responses concise, direct, and actionable for the grower.
"#
    .trim()
    .to_string()
}

pub struct BrainEngine {
    http: reqwest::Client,
    in_flight: Mutex<HashSet<String>>,
    last_wake: Mutex<HashMap<String, DateTime<Utc>>>,
}

impl BrainEngine {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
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
        if cfg.playbook_md.trim().is_empty() {
            cfg.playbook_md = default_playbook_md();
        }
        if cfg.provider != "anthropic" && cfg.provider != "openai_compatible" {
            cfg.provider = "anthropic".into();
        }
        cfg
    }

    pub async fn should_wake(&self, key: &str, debounce_min: u32, now: DateTime<Utc>) -> bool {
        let mut last = self.last_wake.lock().await;
        let min_gap = chrono::Duration::minutes(debounce_min.max(1) as i64);
        if let Some(&prev) = last.get(key)
            && (now - prev) < min_gap
        {
            return false;
        }
        last.insert(key.to_string(), now);
        true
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
             Always inspect live data with `get_room_dossier` and `get_ha_history` before proposing or executing mutating actions.\n\
             Compiled Rust fuses strictly enforce autonomy mode, shadow mode, pump watt interlocks, dose caps, and HA allowlists.\n\
             If a tool returns `executed: false`, clearly explain what you proposed and why it was gated.\n\n\
             ---\n{}",
            cfg.playbook_md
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

        for _round in 0..6 {
            if started.elapsed() > Duration::from_secs(60) {
                return Ok(if final_text.is_empty() {
                    "Stopped after 60s time budget; see tool calls above.".into()
                } else {
                    final_text
                });
            }

            let body = json!({
                "model": cfg.model,
                "max_tokens": 1600,
                "system": system_prompt,
                "tools": tools,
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
            let payload: Value = resp.json().await?;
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
            if tool_uses.is_empty() || stop_reason != "tool_use" {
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
                let (output, executed) = execute_tool(state, &name, &input).await;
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
            "Reached maximum 6 tool-calling rounds.".into()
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

        for _round in 0..6 {
            if started.elapsed() > Duration::from_secs(60) {
                return Ok(if final_text.is_empty() {
                    "Stopped after 60s time budget; see tool calls above.".into()
                } else {
                    final_text
                });
            }

            let body = json!({
                "model": cfg.model,
                "messages": messages,
                "tools": tools,
                "tool_choice": "auto",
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
            let payload: Value = resp.json().await?;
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
            if tool_calls.is_empty() {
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
                let (output, executed) = execute_tool(state, &name, &input).await;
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
            "Reached maximum 6 tool-calling rounds.".into()
        } else {
            final_text
        })
    }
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
            "description": "Operate an allowlisted recovery entity on the room (hold_switches, refill_action, fill_valve, or sensor_node_restarts). Strictly rejected for any other entity even in Autopilot.",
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

/// Executes one tool call through compiled Rust safety, autonomy, shadow, and allowlist guards.
/// Returns `(output_json, executed_flag)`.
pub async fn execute_tool(state: &Arc<AppState>, name: &str, input: &Value) -> (Value, bool) {
    match name {
        "get_room_dossier" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let snap = state.build_snapshot().await;
            if let Some(room) = snap.rooms.into_iter().find(|r| r.config.id == room_id) {
                (json!({ "ok": true, "room": room }), true)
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
    use std::collections::BTreeMap;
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
