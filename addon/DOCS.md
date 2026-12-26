# Xylem — First-Principles Irrigation Controller

Xylem connects directly to Home Assistant over the Supervisor API as a clean I/O bus — creating **zero** custom helper entities.

## Quick Start

1. Open **Xylem** from the Home Assistant sidebar.
2. Click **Add Room** and complete the 90-second setup (Lights → Pump & Zone Valves → Stage Preset & Optional Probes).
3. Watch Xylem's simulated P1/P2/P3 schedule while `shadow: true` is enabled in the add-on Configuration tab.
4. When ready to switch live valves, set `shadow: false` in the add-on Configuration tab and restart.

## Safety Rules

Only **3 Hard Stops** ever halt irrigation:
1. **Room Master Switch OFF**
2. **Physical Hardware Fault** (valve failed to close on readback, leak sensor wet, or low-tank float tripped)
3. **Manual Hold Switch ON** (e.g. tank refill/flush — alerts your phone if held > 45 minutes)

Feed EC drift, feed pH drift, VWC sensor dropouts, and sump pump runtime anomalies **page your phone immediately** without starving your plants. When a VWC probe drops out, Xylem automatically runs the deterministic timed P1 ramp schedule.
