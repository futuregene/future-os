import { useLayoutEffect, useRef, useState } from "react";
import { AppState, type LayoutChangeEvent } from "react-native";
import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { acknowledgeBriefs } from "./reader";

type Box = { y: number; height: number };

// ScrollView mounts even offscreen children. Its viewport and the group's
// origin are in content coordinates; individual cards are relative to the
// group, including in the two-column layout. Never infer visibility by index.
export function useBriefReader(data: CouncilSnapshot, reader: string | undefined, layout: string) {
  const keys = Array.isArray(data.briefKeys) && data.briefKeys.every(key => typeof key === "string" && key) ? data.briefKeys : undefined;
  const mapped = data.moreHistory !== undefined || data.sessions.some(session => session.briefKey !== undefined);
  const viewport = useRef({ top: 0, height: 0 });
  const group = useRef<{ layout: string; y?: number; cards: Map<string, Box> }>({ layout, cards: new Map() });
  const [result, setResult] = useState<{ keys: string[]; ok: boolean }>();
  const check = useRef<(() => void) | undefined>(undefined);
  const mark = useRef<((shown: string[] | undefined) => void) | undefined>(undefined);
  const seen = useRef(new Set<string>());
  useLayoutEffect(() => { seen.current.clear(); }, [keys]);
  useLayoutEffect(() => { group.current = { layout, cards: new Map() }; }, [layout]);

  useLayoutEffect(() => {
    if (!reader || !keys?.length) return;
    const allowed = new Set(keys);
    let frame: number | undefined;
    let current = true;
    const save = (ids: string[], explicit = false) => {
      if (!current || !ids.length || AppState.currentState !== "active") return;
      for (const id of ids) seen.current.add(id);
      void acknowledgeBriefs(reader, ids).then(() => {
        if (current && explicit) setResult({ keys, ok: true });
      }, () => {
        for (const id of ids) seen.current.delete(id);
        if (current && explicit) setResult({ keys, ok: false });
      });
    };
    if (!mapped) {
      // Legacy hosts supply a single, opaque batch with no card mapping.
      save(keys.filter(id => !seen.current.has(id)));
    } else {
      mark.current = shown => { if (shown === keys) save(keys, true); };
      check.current = () => {
        if (frame !== undefined) return;
        frame = requestAnimationFrame(() => {
          frame = undefined;
          const { top, height } = viewport.current;
          const { y: origin, cards } = group.current;
          if (origin === undefined || height <= 0) return;
          const visible: string[] = [];
          for (const [id, card] of cards) {
            if (!allowed.has(id) || seen.current.has(id) || card.height <= 0) continue;
            const y = origin + card.y;
            const overlap = Math.min(y + card.height, top + height) - Math.max(y, top);
            // A clipped edge is not a view. Allow oversized accessibility cards.
            if (overlap >= Math.min(card.height, height) / 2) visible.push(id);
          }
          save(visible);
        });
      };
      check.current();
    }
    return () => {
      current = false;
      check.current = mark.current = undefined;
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  }, [keys, layout, mapped, reader]);

  const onViewport = (top: number, height: number) => {
    viewport.current = { top, height };
    check.current?.();
  };
  const onGroup = (event: LayoutChangeEvent) => {
    if (group.current.layout !== layout) return;
    group.current.y = event.nativeEvent.layout.y;
    check.current?.();
  };
  const onCard = (key: string) => (event: LayoutChangeEvent) => {
    if (group.current.layout !== layout) return;
    group.current.cards.set(key, event.nativeEvent.layout);
    check.current?.();
  };
  return { onViewport, onGroup, onCard, layout, available: mapped && !!keys?.length,
    marked: result?.ok && result.keys === keys, failed: result?.ok === false && result.keys === keys, markAll: () => mark.current?.(keys) };
}
