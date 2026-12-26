# Xylem — Spinal Cord + Frontier Brain Irrigation Controller

Xylem connects directly to Home Assistant over the Supervisor API as a clean I/O bus — creating **zero** custom helper entities.

## Two-Layer Architecture

1. **Spinal Cord (Deterministic Rust Kernel):** Runs the Athena P1/P2/P3 schedule 24/7 even offline or when AI is unavailable. Enforces only **3 Hard Stops** (Master Switch OFF, Physical Hardware Fault, Manual Hold Switch) and compiled physics fuses (valve→pump→close readback, shared-pump mutex, recirculation watt interlock, single-dose and daily dose caps).
2. **Frontier Brain (Optional Tool-Calling AI Agent):** Wakes on non-blocking alerts or interactive grower chat, inspects Home Assistant Recorder history (`get_ha_history`) before diagnosing issues (e.g., empty Bloom jug forensics vs under-dosing), follows your editable **1-page Grower Playbook**, and obeys per-room autonomy modes:
   - **Observe** (default): Diagnoses and proposes actions only.
   - **Assisted**: Can notify your phone and run bounded pH trims (`<= 25 mL` with recirc watt interlock).
   - **Autopilot**: Bounded tool authority subject to compiled Rust physics fuses and entity allowlists.

## Quick Start

1. Open **Xylem** from the Home Assistant sidebar.
2. In **Athena Curve & Setup**, click **Auto-Import F1 & F2 from Home Assistant**.
3. Open **Frontier Brain & Playbook** to paste your Anthropic or OpenAI-compatible API key (optional; also configurable via `ai_api_key` in the add-on options) and tap **Diagnose Room Now**.
4. Leave `shadow: true` enabled while validating live readings and comparisons. Switch `shadow: false` and restart only when ready to control real relays.
