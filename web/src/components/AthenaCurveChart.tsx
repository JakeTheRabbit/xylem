import type { CurvePreview } from "../types";

interface Props {
  preview: CurvePreview;
  lightsOn: string;
  lightsOff: string;
  emergencyFloor: number;
  p1DelayMin: number;
  p3CutoffMin: number;
}

function parseMin(hhmm: string): number {
  const [h, m] = hhmm.split(":").map((n) => parseInt(n, 10) || 0);
  return h * 60 + m;
}

function formatOffsetClock(lightsOnMin: number, offsetHours: number): string {
  const total = (lightsOnMin + Math.round(offsetHours * 60)) % 1440;
  const h = Math.floor(total / 60);
  const m = total % 60;
  return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}`;
}

export function AthenaCurveChart({
  preview,
  lightsOn,
  lightsOff,
  emergencyFloor,
  p1DelayMin,
  p3CutoffMin,
}: Props) {
  const W = 720;
  const H = 205;
  const padL = 40;
  const padR = 14;
  const padT = 20;
  const padB = 28;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  const onMin = parseMin(lightsOn);
  const offMin = parseMin(lightsOff);
  const lightDurH =
    (offMin > onMin ? offMin - onMin : 1440 - onMin + offMin) / 60;

  const p1StartH = p1DelayMin / 60;
  const p1Shots = preview.shots.filter((s) => s.phase === "p1_ramp");
  const p1EndH =
    p1Shots.length > 0
      ? p1Shots[p1Shots.length - 1].hour_from_lights_on + 0.25
      : p1StartH + 0.5;
  const p3StartH = Math.max(p1EndH, lightDurH - p3CutoffMin / 60);

  const x = (h: number) => padL + (Math.min(24, Math.max(0, h)) / 24) * plotW;
  const y = (v: number) => padT + (1 - (Math.min(72, Math.max(18, v)) - 18) / 54) * plotH;

  const pathD = preview.points
    .map(
      (pt, idx) =>
        `${idx === 0 ? "M" : "L"}${x(pt.hour_from_lights_on).toFixed(1)},${y(pt.vwc).toFixed(1)}`
    )
    .join(" ");

  const p2Count = preview.shots.filter((s) => s.phase === "p2_maintain").length;

  return (
    <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/70 p-3.5">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2 text-xs text-zinc-400">
        <span>
          24h Target Curve · Lights <strong className="text-zinc-200">{lightsOn}</strong> →{" "}
          <strong className="text-zinc-200">{lightsOff}</strong>
        </span>
        <span className="font-mono text-[11px] text-zinc-300">
          P1: {p1Shots.length}× ({Math.round(preview.p1_shot_ml)} mL) · P2: {p2Count}× · Total:{" "}
          {preview.total_litres_per_plant.toFixed(2)} L/plant · Est DB:{" "}
          {preview.expected_overnight_db_pct.toFixed(0)}%
        </span>
      </div>

      <svg viewBox={`0 0 ${W} ${H}`} className="block h-48 w-full select-none">
        {/* Phase background windows */}
        <rect
          x={x(p1StartH)}
          y={padT}
          width={Math.max(4, x(p1EndH) - x(p1StartH))}
          height={plotH}
          fill="rgba(59, 130, 246, 0.13)"
        />
        {p3StartH > p1EndH + 0.1 && (
          <rect
            x={x(p1EndH)}
            y={padT}
            width={x(p3StartH) - x(p1EndH)}
            height={plotH}
            fill="rgba(16, 185, 129, 0.09)"
          />
        )}
        <rect
          x={x(lightDurH)}
          y={padT}
          width={Math.max(0, x(24) - x(lightDurH))}
          height={plotH}
          fill="rgba(0, 0, 0, 0.35)"
        />

        {/* Phase Labels */}
        <text
          x={x(p1StartH) + 5}
          y={padT + 13}
          fill="#60a5fa"
          fontSize="10"
          fontWeight="700"
          fontFamily="monospace"
        >
          P1
        </text>
        {p3StartH - p1EndH > 1.0 && (
          <text
            x={x((p1EndH + p3StartH) / 2)}
            y={padT + 13}
            fill="#34d399"
            fontSize="10"
            fontWeight="700"
            fontFamily="monospace"
            textAnchor="middle"
          >
            P2
          </text>
        )}
        <text
          x={x((p3StartH + 24) / 2)}
          y={padT + 13}
          fill="#fbbf24"
          fontSize="10"
          fontWeight="700"
          fontFamily="monospace"
          textAnchor="middle"
        >
          P3 DRYBACK
        </text>

        {/* Horizontal VWC gridlines */}
        {[25, 35, 45, 55, 65].map((v) => (
          <g key={v}>
            <line
              x1={padL}
              y1={y(v)}
              x2={W - padR}
              y2={y(v)}
              stroke="currentColor"
              className="text-zinc-800"
              strokeWidth="1"
            />
            <text
              x={padL - 6}
              y={y(v) + 3}
              fill="#71717a"
              fontSize="10"
              textAnchor="end"
              fontFamily="monospace"
            >
              {v}%
            </text>
          </g>
        ))}

        {/* Emergency rescue floor */}
        {emergencyFloor > 0 && (
          <line
            x1={padL}
            y1={y(emergencyFloor)}
            x2={W - padR}
            y2={y(emergencyFloor)}
            stroke="#ef4444"
            strokeDasharray="4 3"
            strokeOpacity="0.65"
          />
        )}

        {/* Shot tick bars along bottom */}
        {preview.shots.map((s, i) => (
          <line
            key={i}
            x1={x(s.hour_from_lights_on)}
            y1={H - padB}
            x2={x(s.hour_from_lights_on)}
            y2={H - padB - 14}
            stroke={s.phase === "p1_ramp" ? "#60a5fa" : "#34d399"}
            strokeWidth="2.6"
            strokeLinecap="round"
          />
        ))}

        {/* VWC Sawtooth Curve */}
        <path
          d={pathD}
          fill="none"
          stroke="#10b981"
          strokeWidth="2.3"
          strokeLinejoin="round"
        />

        {/* X-axis real clock ticks */}
        {[0, 3, 6, 9, 12, 15, 18, 21, 24].map((h) => (
          <text
            key={h}
            x={x(h)}
            y={H - 8}
            fill="#71717a"
            fontSize="10"
            textAnchor="middle"
            fontFamily="monospace"
          >
            {formatOffsetClock(onMin, h)}
          </text>
        ))}
      </svg>
    </div>
  );
}
