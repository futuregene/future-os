import { useEffect, useLayoutEffect, useRef } from "react";
import { AppState } from "react-native";
import { councilReadPage, councilResolvePage, type CouncilSnapshot } from "@future-os/remote-protocol";
import { useGate } from "./Gate";
import type { Feed } from "./fleet";

export type Device = { desktopId: string; pairId: string; name: string };
export type Reading = { state: "loading" | "offline" | "blocked" | "disabled" | "unsupported" | "failed" } | { state: "ready"; feed: Feed };
export const deviceKey = ({ desktopId, pairId }: Device) => JSON.stringify([desktopId, pairId]);

/** A reader never owns a journal, starts discovery or has a mutation method.
 * A focused visit reopens the existing device-specific editor. A slow or
 * restarting computer cannot delay publishing another computer's inbox. */
export function FleetFeed({ device, update, revision, paused }: {
  device: Device; update(key: string, value?: Reading): void; revision: number; paused: boolean;
}) {
  const { desktopId, pairId, name } = device;
  const key = deviceKey(device);
  const { refresh: gateRefresh, verified, failed, allowed, status, reader, readable, supported, remote, desktopOnline } = useGate(desktopId);
  const scopeId = status?.scopeId;
  const state = !desktopOnline ? "offline" : !supported ? "unsupported" : !readable ? "blocked" : failed ? "failed"
    : !verified ? "loading" : !allowed || !reader || !scopeId ? "disabled" : "ready";
  const request = remote.councilRequest;
  const retry = useRef(revision);
  const recheck = gateRefresh;
  useEffect(() => {
    if (revision !== retry.current) {
      retry.current = revision;
      if (!allowed || failed) void recheck();
    }
  }, [revision, allowed, failed, recheck]);
  const cached = useRef<CouncilSnapshot | undefined>(undefined);
  // Drop a previous account's content before paint. Revocation is never
  // treated as a transient issue that can reuse old rows on another host.
  useLayoutEffect(() => {
    cached.current = undefined;
    update(key, { state: state === "ready" ? "loading" : state });
    return () => update(key);
  }, [key, state, scopeId, update]);
  useEffect(() => {
    if (state !== "ready" || !reader || !scopeId || (paused && cached.current)) return;
    let alive = true;
    let generation = 0;
    let inFlight = false;
    let deadline: ReturnType<typeof setTimeout>;
    function fail() {
      generation++;
      inFlight = false;
      cached.current = undefined;
      update(key, { state: "failed" });
    }
    const read = async () => {
      if (inFlight || AppState.currentState !== "active") return;
      const turn = ++generation;
      inFlight = true;
      deadline = setTimeout(fail, 25_000);
      try {
        const base = cached.current;
        const query = councilReadPage(scopeId, undefined, 0, base);
        const reply = await request(desktopId, query);
        if (!alive || turn !== generation) return;
        const data = councilResolvePage(query, reply, base);
        if (!data.signedIn || !data.enabled || data.scopeId !== scopeId || ![data.projects, data.sessions, data.entries, data.receipts, data.duties].every(Array.isArray)) {
          clearTimeout(deadline); fail(); return;
        }
        cached.current = data;
        update(key, { state: "ready", feed: { desktopId, pairId, name, scopeId, reader, data, synced: Date.now() } });
      } catch {
        if (alive && turn === generation) { clearTimeout(deadline); fail(); }
      } finally {
        if (alive && turn === generation) { clearTimeout(deadline); inFlight = false; }
      }
    };
    const foreground = AppState.addEventListener("change", value => {
      if (value === "active") void read();
      else { generation++; clearTimeout(deadline); inFlight = false; update(key, { state: "loading" }); }
    });
    void read();
    const timer = setInterval(() => void read(), 30_000);
    return () => { alive = false; clearInterval(timer); clearTimeout(deadline); foreground.remove(); };
  }, [desktopId, pairId, name, request, key, reader, scopeId, state, update, revision, paused]);
  return null;
}
