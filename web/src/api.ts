import type {
  AutonomyMode,
  BrainConfigUpdate,
  BrainConfigView,
  BrainRunRecord,
  BrainStateResponse,
  CurvePreview,
  DoseExecutionReport,
  EntityPickerItem,
  RoomConfig,
  SystemSnapshot,
} from "./types";

function apiUrl(subpath: string): string {
  const clean = subpath.replace(/^\/+/, "");
  return new URL(
    clean,
    window.location.href.endsWith("/") ? window.location.href : window.location.href + "/"
  ).toString();
}

export function wsStreamUrl(): string {
  const u = new URL(apiUrl("api/stream"));
  u.protocol = u.protocol === "https:" ? "wss:" : "ws:";
  return u.toString();
}

async function req<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(apiUrl(path), {
    headers: { "Content-Type": "application/json" },
    ...init,
  });
  if (!res.ok) {
    const body = await res.json().catch(() => ({}));
    throw new Error(body.error || `Request failed (${res.status})`);
  }
  return res.json();
}

export const api = {
  getState: () => req<SystemSnapshot>("api/state"),
  previewCurve: (cfg: RoomConfig) =>
    req<CurvePreview>("api/preview", { method: "POST", body: JSON.stringify(cfg) }),
  saveRoom: (cfg: RoomConfig) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(cfg.id)}`, {
      method: "PUT",
      body: JSON.stringify(cfg),
    }),
  deleteRoom: (id: string) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(id)}`, { method: "DELETE" }),
  toggleRoom: (id: string, enabled: boolean) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(id)}/toggle`, {
      method: "POST",
      body: JSON.stringify({ enabled }),
    }),
  setAutonomy: (id: string, mode: AutonomyMode) =>
    req<{ ok: boolean; mode: AutonomyMode }>(`api/rooms/${encodeURIComponent(id)}/autonomy`, {
      method: "POST",
      body: JSON.stringify({ mode }),
    }),
  setStage: (id: string, stage: string) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(id)}/stage`, {
      method: "POST",
      body: JSON.stringify({ stage }),
    }),
  fireManualShot: (id: string, zone_id: number, duration_s?: number) =>
    req<{ ok: boolean; duration_s: number }>(`api/rooms/${encodeURIComponent(id)}/shot`, {
      method: "POST",
      body: JSON.stringify({ zone_id, duration_s }),
    }),
  stopRoom: (id: string) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(id)}/stop`, { method: "POST" }),
  clearFault: (id: string) =>
    req<{ ok: boolean }>(`api/rooms/${encodeURIComponent(id)}/clear-fault`, { method: "POST" }),
  manualDose: (id: string, pump_id: string, ml: number, with_recirc = true) =>
    req<{ ok: boolean; report: DoseExecutionReport }>(
      `api/rooms/${encodeURIComponent(id)}/dose`,
      {
        method: "POST",
        body: JSON.stringify({ pump_id, ml, with_recirc }),
      }
    ),
  getBrain: () => req<BrainStateResponse>("api/brain"),
  saveBrainConfig: (update: BrainConfigUpdate) =>
    req<{ ok: boolean; config: BrainConfigView }>("api/brain/config", {
      method: "PUT",
      body: JSON.stringify(update),
    }),
  brainChat: (room_id: string | null, message: string) =>
    req<BrainRunRecord>("api/brain/chat", {
      method: "POST",
      body: JSON.stringify({ room_id, message }),
    }),
  wakeBrain: (roomId: string) =>
    req<BrainRunRecord>(`api/brain/wake/${encodeURIComponent(roomId)}`, {
      method: "POST",
    }),
  autoImportHa: () =>
    req<{ ok: boolean; imported: string[] }>("api/ha/auto-import", { method: "POST" }),
  ackEvent: (eventId: number) =>
    req<{ ok: boolean }>(`api/events/${eventId}/ack`, { method: "POST" }),
  getHaEntities: () =>
    req<{ entities: EntityPickerItem[]; notify_services: string[] }>("api/ha/entities"),
};
