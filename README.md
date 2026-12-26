# Xylem

**First-principles P1 / P2 / P3 precision irrigation controller for Home Assistant.**

Built from a clean slate around plant hydraulics and textbook substrate crop steering — zero Home Assistant helper entities, one single Rust binary, one SQLite database, and a 3-screen mobile-first dashboard.

## Why Xylem Exists

Irrigation controllers fail when dozens of well-intentioned "if-this-then-that" rules silently block watering, or when configuration is scattered across hundreds of helper entities, YAML files, and state stores.

Xylem enforces three architectural laws:

1. **Home Assistant is an I/O bus, not a state machine.** Xylem creates **0** Home Assistant entities. It reads sensors and switches relays directly over the Home Assistant / Supervisor API, storing each room as a single human-readable JSON document in SQLite.
2. **Never starve the plants (3 Hard Stops vs. Non-Blocking Alerts).**
   - **Hard Stops (3 total):**
     1. Room Master Switch OFF
     2. Physical Hardware Fault (valve failed to close on readback, floor leak sensor wet, or physical low-tank float tripped)
     3. Active Manual Hold Switch (e.g., batch tank refill/dosing — alerts your phone if held > 45 minutes)
   - **Alerts Only (never block watering):** Feed EC drift (e.g., late-flower flush), feed pH drift, sump pump stuck on, or a dead VWC probe **page your phone immediately** while keeping your plants watered. When a VWC probe drops offline, Xylem automatically runs the deterministic timed P1 ramp fallback.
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
