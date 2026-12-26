# Xylem

**First-principles P1 / P2 / P3 precision irrigation controller for Home Assistant.**

Built from a clean slate around plant hydraulics and textbook substrate crop steering — zero Home Assistant helper entities, one single Rust binary, one SQLite database, and a 3-screen mobile-first dashboard.

## Screenshots

![Live Room Command Deck](docs/screenshots/01-live-room.png)
![Closed-Loop Tank & Chemistry Autopilot](docs/screenshots/02-tank-chemistry.png)
![Athena P1/P2/P3 Curve Studio](docs/screenshots/03-irrigation-curve.png)
![90-Second Setup & Autonomous Self-Heal](docs/screenshots/04-setup-self-heal.png)

## Why Xylem Exists

Irrigation controllers fail when dozens of well-intentioned "if-this-then-that" rules silently block watering, or when configuration is scattered across hundreds of helper entities, YAML files, and state stores.

Xylem enforces three architectural laws:

1. **Home Assistant is an I/O bus, not a state machine.** Xylem creates **0** Home Assistant entities. It reads sensors and switches relays directly over the Home Assistant / Supervisor API, storing each room as a single human-readable JSON document in SQLite.
2. **Never starve the plants — intelligently fix the blocker (`healer.rs`).**
   Every blocker runs through a deterministic 4-stage pipeline (`DETECT → BOUNDED FIX → VERIFY → WATER`):
   - **Tank Empty Auto-Refill:** Triggers the room's refill script or fill valve (with a hard `max_fill_min` flood timeout), holds the pump only until the low float clears, and automatically resumes queued shots.
   - **Zombie Hold Auto-Clear:** If a manual hold switch (e.g., `fill_mode` or a crashed dosing script) stays stuck ON past `zombie_hold_min` (35 min), Xylem automatically turns it off, alerts your phone, and resumes watering.
   - **Dual-Probe Failover & Bounded Chemistry Remedy:** Automatically fails over from a dead/implausible primary EC/pH probe to a backup probe, fires up to 2 bounded pH micro-doses (with mix wait) or fresh-water dilution for salt spikes, and still delivers survival water inside biological limits (`pH 4.3–7.8`).
   - **3-Tier VWC Sensor Degradation:** Live zone probe → **Sibling-Row Peer Inference** (steers a row with a dead probe from healthy rows in the same room!) + one-shot ESPHome node reboot → deterministic Timed P1/P2 schedule.
   - **Actuator Self-Heal & Row Isolation:** 3x open retry (isolating only a dead row so sibling rows keep watering), pump zero-watt relay cycle + backup-pump failover, and rapid solenoid pulse-unseat if a valve reads ON after close.
3. **90-second human setup, zero AI required.** Pick one of 4 stage presets (**Vegetative**, **Stretch W1–3**, **Bulk W4–7**, **Finish W8–9+**) or drag 6 sliders while watching the live 24-hour VWC & shot preview curve update in real time.

## Physics & Daily Phases

All valve runtimes derive directly from substrate volume and emitter flow:

```text
shot_ml      = media_litres * 1000 * (shot_pct / 100)
shot_seconds = shot_ml / ((flow_lph_per_plant * 1000) / 3600)
```

- **P1 (Morning Ramp):** Waits `p1_delay_min` after lights-on for morning transpiration wake-up, then pulses `p1_shot_pct` every `p1_interval_min` up to `p1_max_shots` (or early plateau at field capacity).
- **P2 (Maintenance Window):** Runs from the end of P1 until `lights_off - p3_cutoff_min`. Fires `p2_shot_pct` whenever VWC drops by `p2_trigger_db_pct` from today's peak (set `0%` for Generative steering).
- **P3 (Overnight Dryback):** Zero scheduled shots from pre-dark cutoff until the next day's P1 ramp, with an optional `emergency_vwc_floor` rescue shot (rate-limited to max 1 per 2 hours).

## Install as a Home Assistant Add-on

1. In Home Assistant, go to **Settings → Add-ons → Add-on Store → ⋮ → Repositories**.
2. Add `https://github.com/JakeTheRabbit/xylem`.
3. Install **Xylem** and start it. By default `shadow: true` is active so Xylem simulates and charts its schedule without switching any relays until you disable shadow mode.

## Local Development

```bash
cd web && npm install && npm run build
cd .. && cargo test
cargo run
```

Open `http://127.0.0.1:8422` (starts automatically in Demo Simulator mode when `SUPERVISOR_TOKEN` / `XYLEM_HA_URL` are unset).
