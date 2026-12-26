use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HaEntityState {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Value,
    #[serde(default)]
    pub last_changed: String,
    #[serde(default)]
    pub last_updated: String,
}

impl HaEntityState {
    pub fn is_available(&self) -> bool {
        let s = self.state.trim();
        !s.is_empty()
            && !s.eq_ignore_ascii_case("unavailable")
            && !s.eq_ignore_ascii_case("unknown")
            && !s.eq_ignore_ascii_case("none")
    }

    pub fn as_f64(&self) -> Option<f64> {
        if !self.is_available() {
            return None;
        }
        self.state
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
    }

    pub fn friendly_name(&self) -> String {
        self.attributes
            .get("friendly_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&self.entity_id)
            .to_string()
    }

    pub fn unit(&self) -> Option<String> {
        self.attributes
            .get("unit_of_measurement")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    #[cfg(test)]
    pub fn mock(state: &str) -> Self {
        Self {
            entity_id: "mock.entity".into(),
            state: state.into(),
            attributes: json!({}),
            last_changed: String::new(),
            last_updated: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityPickerItem {
    pub entity_id: String,
    pub domain: String,
    pub friendly_name: String,
    pub state: String,
    pub unit: Option<String>,
}

#[async_trait]
pub trait HaBackend: Send + Sync {
    fn mode_label(&self) -> &'static str;
    async fn fetch_all_states(&self) -> Result<HashMap<String, HaEntityState>>;
    async fn read_entity(&self, entity_id: &str) -> Result<Option<HaEntityState>>;
    async fn set_switch(&self, entity_id: &str, on: bool) -> Result<()>;
    async fn set_number(&self, entity_id: &str, value: f64) -> Result<()>;
    async fn trigger_entity(&self, entity_or_service: &str) -> Result<()>;
    async fn send_notification(
        &self,
        service_target: &str,
        title: &str,
        message: &str,
    ) -> Result<()>;
    async fn list_services(&self) -> Result<Vec<String>>;
    async fn fetch_history(&self, entity_ids: &[String], hours: f64) -> Result<Value>;
}

pub struct LiveHaClient {
    base_url: String,
    token: String,
    mode: &'static str,
    http: reqwest::Client,
}

impl LiveHaClient {
    pub fn new(base_url: String, token: String, mode: &'static str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .context("building HTTP client")?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            mode,
            http,
        })
    }

    pub fn from_env() -> Result<Option<Self>> {
        if let Ok(url) = std::env::var("XYLEM_HA_URL")
            && !url.trim().is_empty()
        {
            let tok = std::env::var("XYLEM_HA_TOKEN")
                .context("XYLEM_HA_URL is set, so XYLEM_HA_TOKEN is required")?;
            return Ok(Some(Self::new(url, tok, "home_assistant_external")?));
        }
        if let Ok(sup_tok) = std::env::var("SUPERVISOR_TOKEN")
            && !sup_tok.trim().is_empty()
        {
            return Ok(Some(Self::new(
                "http://supervisor/core/api".into(),
                sup_tok,
                "home_assistant_supervisor",
            )?));
        }
        Ok(None)
    }

    async fn call_service(&self, domain: &str, service: &str, body: Value) -> Result<()> {
        let url = format!("{}/services/{}/{}", self.base_url, domain, service);
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {domain}.{service}"))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("HA service {domain}.{service} returned {code}: {text}");
        }
        Ok(())
    }
}

#[async_trait]
impl HaBackend for LiveHaClient {
    fn mode_label(&self) -> &'static str {
        self.mode
    }

    async fn fetch_all_states(&self) -> Result<HashMap<String, HaEntityState>> {
        let url = format!("{}/states", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("GET /states")?;
        if !resp.status().is_success() {
            bail!("HA GET /states returned {}", resp.status());
        }
        let list: Vec<HaEntityState> = resp.json().await.context("decoding HA /states")?;
        Ok(list.into_iter().map(|s| (s.entity_id.clone(), s)).collect())
    }

    async fn read_entity(&self, entity_id: &str) -> Result<Option<HaEntityState>> {
        let url = format!("{}/states/{}", self.base_url, entity_id);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .with_context(|| format!("GET /states/{entity_id}"))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            bail!("HA GET /states/{entity_id} returned {}", resp.status());
        }
        Ok(Some(resp.json().await?))
    }

    async fn set_switch(&self, entity_id: &str, on: bool) -> Result<()> {
        let domain = entity_id.split('.').next().unwrap_or("switch");
        let (svc_domain, svc_name) = match domain {
            "switch" => ("switch", if on { "turn_on" } else { "turn_off" }),
            "input_boolean" => ("input_boolean", if on { "turn_on" } else { "turn_off" }),
            "valve" => ("valve", if on { "open_valve" } else { "close_valve" }),
            _ => ("homeassistant", if on { "turn_on" } else { "turn_off" }),
        };
        self.call_service(svc_domain, svc_name, json!({ "entity_id": entity_id }))
            .await
    }

    async fn set_number(&self, entity_id: &str, value: f64) -> Result<()> {
        let domain = entity_id.split('.').next().unwrap_or("number");
        let svc_domain = if domain == "input_number" {
            "input_number"
        } else {
            "number"
        };
        self.call_service(
            svc_domain,
            "set_value",
            json!({ "entity_id": entity_id, "value": (value * 10.0).round() / 10.0 }),
        )
        .await
    }

    async fn trigger_entity(&self, entity_or_service: &str) -> Result<()> {
        let clean = entity_or_service.trim();
        if clean.is_empty() {
            return Ok(());
        }
        if let Some((dom, svc)) = clean.split_once('/')
            && dom == "script"
        {
            return self.call_service("script", svc, json!({})).await;
        }
        let domain = clean.split('.').next().unwrap_or("switch");
        match domain {
            "button" => {
                self.call_service("button", "press", json!({ "entity_id": clean }))
                    .await
            }
            "input_button" => {
                self.call_service("input_button", "press", json!({ "entity_id": clean }))
                    .await
            }
            "script" => {
                self.call_service("script", "turn_on", json!({ "entity_id": clean }))
                    .await
            }
            _ => self.set_switch(clean, true).await,
        }
    }

    /// Supports both `notify/mobile_app_x` (`notify.mobile_app_x`) AND `script/crop_steering_push`
    /// (`script.crop_steering_push`), so custom push scripts work out of the box.
    async fn send_notification(
        &self,
        service_target: &str,
        title: &str,
        message: &str,
    ) -> Result<()> {
        let clean = service_target.trim();
        if clean.is_empty() {
            return Ok(());
        }
        let (domain, service) = if let Some((d, s)) = clean.split_once('/') {
            (d.trim(), s.trim())
        } else if let Some((d, s)) = clean.split_once('.') {
            (d.trim(), s.trim())
        } else {
            ("notify", clean)
        };

        if domain == "script" {
            self.call_service(
                "script",
                service,
                json!({
                    "title": title,
                    "message": message,
                }),
            )
            .await
        } else {
            self.call_service(
                domain,
                service,
                json!({
                    "title": title,
                    "message": message,
                }),
            )
            .await
        }
    }

    async fn list_services(&self) -> Result<Vec<String>> {
        let url = format!("{}/services", self.base_url);
        let resp = self.http.get(&url).bearer_auth(&self.token).send().await?;
        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let arr: Vec<Value> = resp.json().await.unwrap_or_default();
        let mut out = Vec::new();
        for item in arr {
            let Some(dom) = item.get("domain").and_then(|v| v.as_str()) else {
                continue;
            };
            if dom != "notify" && dom != "script" {
                continue;
            }
            if let Some(svcs) = item.get("services").and_then(|v| v.as_object()) {
                for name in svcs.keys() {
                    if dom == "script"
                        && (name == "turn_on"
                            || name == "turn_off"
                            || name == "reload"
                            || name == "toggle")
                    {
                        continue;
                    }
                    out.push(format!("{dom}/{name}"));
                }
            }
        }
        out.sort();
        Ok(out)
    }

    async fn fetch_history(&self, entity_ids: &[String], hours: f64) -> Result<Value> {
        let clean_ids: Vec<String> = entity_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(12)
            .collect();
        if clean_ids.is_empty() {
            return Ok(json!({ "window_hours": hours, "entities": {} }));
        }
        let clamped_h = hours.clamp(0.25, 72.0);
        let start = (chrono::Utc::now() - chrono::Duration::seconds((clamped_h * 3600.0) as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let filter = clean_ids.join(",");
        let url = format!(
            "{}/history/period/{}?filter_entity_id={}&minimal_response&no_attributes",
            self.base_url, start, filter
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("GET /history/period")?;
        if !resp.status().is_success() {
            bail!("HA GET /history/period returned {}", resp.status());
        }
        let series_list: Vec<Vec<Value>> = resp.json().await.unwrap_or_default();
        let mut out_map = serde_json::Map::new();
        for series in series_list {
            let Some(eid) = series
                .first()
                .and_then(|v| v.get("entity_id"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                continue;
            };
            let compact = downsample_history(&series, 48);
            out_map.insert(eid, Value::Array(compact));
        }
        Ok(json!({ "window_hours": clamped_h, "entities": out_map }))
    }
}

fn downsample_history(series: &[Value], max_points: usize) -> Vec<Value> {
    if series.is_empty() {
        return Vec::new();
    }
    let to_pt = |v: &Value| {
        let t = v
            .get("last_changed")
            .or_else(|| v.get("last_updated"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let s = v.get("state").and_then(|x| x.as_str()).unwrap_or("");
        json!({ "t": t, "s": s })
    };
    if series.len() <= max_points {
        return series.iter().map(to_pt).collect();
    }

    // Preserve first, last, numeric min/max, non-numeric transitions, and evenly spaced samples
    let mut keep = std::collections::BTreeSet::new();
    keep.insert(0);
    keep.insert(series.len() - 1);

    let mut min_pt: Option<(f64, usize)> = None;
    let mut max_pt: Option<(f64, usize)> = None;
    let mut prev_state: Option<&str> = None;
    let mut transitions = Vec::new();
    for (i, item) in series.iter().enumerate() {
        let s = item.get("state").and_then(|x| x.as_str()).unwrap_or("");
        if let Ok(num) = s.parse::<f64>()
            && num.is_finite()
        {
            if min_pt.is_none_or(|(m, _)| num < m) {
                min_pt = Some((num, i));
            }
            if max_pt.is_none_or(|(m, _)| num > m) {
                max_pt = Some((num, i));
            }
        } else if prev_state != Some(s) {
            transitions.push(i);
        }
        prev_state = Some(s);
    }
    if let Some((_, i)) = min_pt {
        keep.insert(i);
    }
    if let Some((_, i)) = max_pt {
        keep.insert(i);
    }
    for i in transitions.into_iter().take(max_points / 2) {
        keep.insert(i);
    }

    let step = (series.len() as f64) / (max_points as f64);
    for k in 0..max_points {
        let idx = ((k as f64) * step).floor() as usize;
        if idx < series.len() && keep.len() < max_points {
            keep.insert(idx);
        }
    }

    keep.into_iter().map(|i| to_pt(&series[i])).collect()
}

/// Self-contained in-memory Home Assistant simulator used when running locally without HA credentials
/// and in integration tests.
pub struct DemoHaClient {
    pub states: RwLock<HashMap<String, HaEntityState>>,
    pub notifications: RwLock<Vec<(String, String, String)>>,
}

impl DemoHaClient {
    pub fn new_seeded() -> Self {
        let mut m = HashMap::new();
        let mut put = |id: &str, st: &str, name: &str, unit: Option<&str>| {
            let mut attrs = json!({ "friendly_name": name });
            if let Some(u) = unit {
                attrs["unit_of_measurement"] = json!(u);
            }
            m.insert(
                id.to_string(),
                HaEntityState {
                    entity_id: id.to_string(),
                    state: st.to_string(),
                    attributes: attrs,
                    last_changed: chrono::Utc::now().to_rfc3339(),
                    last_updated: chrono::Utc::now().to_rfc3339(),
                },
            );
        };

        put(
            "switch.f2_main_pump",
            "off",
            "F2 Main Irrigation Pump",
            None,
        );
        put("switch.f2_mainline", "off", "F2 Mainline Solenoid", None);
        put("switch.f2_row1", "off", "F2 Row 1 Valve", None);
        put("switch.f2_row2", "off", "F2 Row 2 Valve", None);
        put("switch.f2_row3", "off", "F2 Row 3 Valve", None);
        put("sensor.f2_row1_vwc", "54.2", "F2 Row 1 VWC", Some("%"));
        put("sensor.f2_row2_vwc", "51.8", "F2 Row 2 VWC", Some("%"));
        put("sensor.f2_row3_vwc", "49.6", "F2 Row 3 VWC", Some("%"));
        put(
            "sensor.f2_row1_ec",
            "4.2",
            "F2 Row 1 Pore EC",
            Some("mS/cm"),
        );
        put(
            "sensor.f2_row2_ec",
            "4.5",
            "F2 Row 2 Pore EC",
            Some("mS/cm"),
        );
        put(
            "sensor.f2_row3_ec",
            "4.6",
            "F2 Row 3 Pore EC",
            Some("mS/cm"),
        );
        put("sensor.f2_feed_ec", "2.8", "F2 Feed Tank EC", Some("mS/cm"));
        put("sensor.f2_feed_ph", "6.05", "F2 Feed Tank pH", Some("pH"));
        put("sensor.f2_tank_level", "84", "F2 Tank Level", Some("%"));
        put(
            "sensor.f2_sump_power",
            "0.4",
            "F2 Sump Pump Power",
            Some("W"),
        );
        put(
            "binary_sensor.f2_tank_low_float",
            "on",
            "F2 Tank Float (ON=OK)",
            None,
        );
        put(
            "binary_sensor.f2_floor_leak",
            "off",
            "F2 Floor Leak Sensor",
            None,
        );
        put(
            "input_boolean.f2_dosing_hold",
            "off",
            "F2 Batch Dosing Hold",
            None,
        );
        put(
            "script.f2_auto_refill",
            "off",
            "F2 Auto Tank Refill & Dose",
            None,
        );
        put(
            "switch.f2_recirc_valve",
            "off",
            "F2 Tank Recirculation Valve",
            None,
        );
        put(
            "switch.f2_ro_fill_valve",
            "off",
            "F2 RO Fill Solenoid",
            None,
        );
        put(
            "sensor.f2_pump_power",
            "245.0",
            "F2 Main Pump Power",
            Some("W"),
        );
        put(
            "number.f2_peri_balance_ml",
            "300",
            "Balance (pH Up) Dose mL",
            Some("mL"),
        );
        put(
            "button.f2_peri_balance_start",
            "idle",
            "Balance (pH Up) Dose Start",
            None,
        );
        put(
            "number.f2_peri_core_ml",
            "1080",
            "Athena Core Dose mL",
            Some("mL"),
        );
        put(
            "button.f2_peri_core_start",
            "idle",
            "Athena Core Start",
            None,
        );
        put(
            "number.f2_peri_bloom_ml",
            "1800",
            "Athena Bloom Dose mL",
            Some("mL"),
        );
        put(
            "button.f2_peri_bloom_start",
            "idle",
            "Athena Bloom Start",
            None,
        );
        put(
            "number.f2_peri_cleanse_ml",
            "200",
            "Athena Cleanse Dose mL",
            Some("mL"),
        );
        put(
            "button.f2_peri_cleanse_start",
            "idle",
            "Athena Cleanse Start",
            None,
        );
        put(
            "number.f2_peri_ph_down_ml",
            "15",
            "pH Down Dose mL",
            Some("mL"),
        );
        put(
            "button.f2_peri_ph_down_start",
            "idle",
            "pH Down Start",
            None,
        );

        Self {
            states: RwLock::new(m),
            notifications: RwLock::new(Vec::new()),
        }
    }
}

#[async_trait]
impl HaBackend for DemoHaClient {
    fn mode_label(&self) -> &'static str {
        "demo_simulator"
    }

    async fn fetch_all_states(&self) -> Result<HashMap<String, HaEntityState>> {
        Ok(self.states.read().await.clone())
    }

    async fn read_entity(&self, entity_id: &str) -> Result<Option<HaEntityState>> {
        Ok(self.states.read().await.get(entity_id).cloned())
    }

    async fn set_switch(&self, entity_id: &str, on: bool) -> Result<()> {
        let mut map = self.states.write().await;
        let now = chrono::Utc::now().to_rfc3339();
        let val = if on { "on" } else { "off" };
        if let Some(st) = map.get_mut(entity_id) {
            st.state = val.to_string();
            st.last_changed = now.clone();
            st.last_updated = now;
        } else {
            map.insert(
                entity_id.to_string(),
                HaEntityState {
                    entity_id: entity_id.to_string(),
                    state: val.to_string(),
                    attributes: json!({ "friendly_name": entity_id }),
                    last_changed: now.clone(),
                    last_updated: now,
                },
            );
        }
        Ok(())
    }

    async fn send_notification(
        &self,
        service_target: &str,
        title: &str,
        message: &str,
    ) -> Result<()> {
        self.notifications.write().await.push((
            service_target.to_string(),
            title.to_string(),
            message.to_string(),
        ));
        Ok(())
    }

    async fn trigger_entity(&self, entity_or_service: &str) -> Result<()> {
        self.set_switch(entity_or_service, true).await
    }

    async fn set_number(&self, entity_id: &str, value: f64) -> Result<()> {
        let mut map = self.states.write().await;
        let now = chrono::Utc::now().to_rfc3339();
        let val = format!("{:.1}", value);
        if let Some(st) = map.get_mut(entity_id) {
            st.state = val;
            st.last_changed = now.clone();
            st.last_updated = now;
        } else {
            map.insert(
                entity_id.to_string(),
                HaEntityState {
                    entity_id: entity_id.to_string(),
                    state: val,
                    attributes: json!({ "friendly_name": entity_id, "unit_of_measurement": "mL" }),
                    last_changed: now.clone(),
                    last_updated: now,
                },
            );
        }
        Ok(())
    }

    async fn list_services(&self) -> Result<Vec<String>> {
        Ok(vec![
            "notify/mobile_app_phone".into(),
            "script/crop_steering_push".into(),
        ])
    }

    async fn fetch_history(&self, entity_ids: &[String], hours: f64) -> Result<Value> {
        let clamped_h = hours.clamp(0.25, 72.0);
        let now = chrono::Utc::now();
        let states = self.states.read().await;
        let mut entities = serde_json::Map::new();

        for raw in entity_ids.iter().take(12) {
            let eid = raw.trim();
            if eid.is_empty() {
                continue;
            }
            let current = states
                .get(eid)
                .map(|s| s.state.clone())
                .unwrap_or_else(|| "unknown".into());

            let pts = if eid.contains("feed_ec") {
                // Realistic batch trace illustrating Core raising EC while Bloom ran empty (+0.0)
                vec![
                    json!({ "t": (now - chrono::Duration::minutes(240)).to_rfc3339(), "s": "0.18" }),
                    json!({ "t": (now - chrono::Duration::minutes(220)).to_rfc3339(), "s": "0.96" }),
                    json!({ "t": (now - chrono::Duration::minutes(205)).to_rfc3339(), "s": "0.97" }),
                    json!({ "t": (now - chrono::Duration::minutes(120)).to_rfc3339(), "s": "0.96" }),
                    json!({ "t": now.to_rfc3339(), "s": current }),
                ]
            } else if eid.contains("bloom") && eid.contains("start") {
                vec![
                    json!({ "t": (now - chrono::Duration::minutes(210)).to_rfc3339(), "s": (now - chrono::Duration::minutes(210)).to_rfc3339() }),
                    json!({ "t": now.to_rfc3339(), "s": current }),
                ]
            } else if eid.contains("core") && eid.contains("start") {
                vec![
                    json!({ "t": (now - chrono::Duration::minutes(225)).to_rfc3339(), "s": (now - chrono::Duration::minutes(225)).to_rfc3339() }),
                    json!({ "t": now.to_rfc3339(), "s": current }),
                ]
            } else if let Ok(v) = current.parse::<f64>() {
                vec![
                    json!({ "t": (now - chrono::Duration::minutes((clamped_h * 60.0) as i64)).to_rfc3339(), "s": format!("{:.2}", v + 0.15) }),
                    json!({ "t": (now - chrono::Duration::minutes((clamped_h * 30.0) as i64)).to_rfc3339(), "s": format!("{:.2}", v + 0.06) }),
                    json!({ "t": now.to_rfc3339(), "s": current }),
                ]
            } else {
                vec![
                    json!({ "t": (now - chrono::Duration::minutes((clamped_h * 60.0) as i64)).to_rfc3339(), "s": current }),
                    json!({ "t": now.to_rfc3339(), "s": current }),
                ]
            };
            entities.insert(eid.to_string(), Value::Array(pts));
        }

        Ok(json!({ "window_hours": clamped_h, "entities": entities }))
    }
}
