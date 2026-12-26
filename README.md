# Xylem

**First-principles P1 / P2 / P3 irrigation controller with a deterministic Rust Spinal Cord and an optional Frontier AI Brain.**

Zero Home Assistant helper entities, one single Rust binary, one SQLite database, and a 4-tab mobile-first dashboard.

## Screenshots

![Live Room Command Deck](docs/screenshots/01-live-room.png)
![Frontier Brain & Playbook](docs/screenshots/02-frontier-brain.png)
![Tank & Peristaltic Rack](docs/screenshots/03-tank-dosing.png)
![Athena Curve & Setup](docs/screenshots/04-athena-setup.png)

## Architecture: Spinal Cord + Frontier Brain

Instead of brittle `if/else` self-healing trees and blind EC boosters that overdose nutrients when a single jug runs dry, Xylem separates concerns into two clean layers:

1. **Layer 1 — Spinal Cord (Deterministic Rust Kernel)**
   - Executes Athena P1 / P2 / P3 irrigation 24/7 even with zero internet or AI outage.
   - **Home Assistant is strictly an I/O bus** — creates **0** custom helper entities.
   - Only **3 Hard Stops** ever halt watering:
     1. **Room Master Switch OFF**
     2. **Physical Hardware Fault** (wet leak sensor, welded-open valve, or verified low-tank float)
     3. **Manual Hold Switch ON**
   - Compiled physics fuses on every mutating call: valve→pump→close readback, shared-pump mutex, recirculation watt interlock (`>= mix_min_watts`), single-dose and daily dose caps, and `shadow` dry-run override.

2. **Layer 2 — Frontier Brain (`src/brain.rs`)**
   - Multi-turn tool-calling agent supporting **Anthropic** (`/v1/messages`) and **OpenAI-compatible** (`/v1/chat/completions`) endpoints.
   - Full Home Assistant Recorder history (`get_ha_history`) so it runs **empty-jug forensics** before diagnosing low EC (e.g., if Core moved EC `+0.78` and Bloom moved `+0.01`, it refuses to dose Core and alerts the grower to swap Bloom).
   - Follows an editable **Grower Playbook** ([`src/playbook/current.md`](src/playbook/current.md)) built on Athena's irrigation targets and real faults. An unedited playbook updates with the app; **Site notes** hold what is true only for your rooms and are never overwritten.
   - 3 per-room autonomy levels: **Observe** (default, read + propose only), **Assisted** (alerts + bounded pH trims `<= 25 mL`), and **Autopilot** (bounded tools inside compiled Rust fuses and entity allowlists).

## Install as a Home Assistant Add-on

1. In Home Assistant, go to **Settings → Add-ons → Add-on Store → ⋮ → Repositories**.
2. Add `https://github.com/JakeTheRabbit/xylem`.
3. Install **Xylem** and start it. It starts safely in **`shadow: true`** and **`Observe`** mode.

## Local Development

```bash
cd web && npm install && npm run build
cd .. && cargo test
cargo run
```

Open `http://127.0.0.1:8422` (starts automatically in Demo Simulator mode when `SUPERVISOR_TOKEN` / `XYLEM_HA_URL` are unset).
