import { useLayoutEffect, useMemo, useRef } from "react";
import { AppState, type LayoutChangeEvent } from "react-native";
import { acknowledgeBriefs } from "./reader";
import type { Ticket } from "./fleet";

type Measurement = { y: number; height: number; reader: string; key: string; seen: boolean };

// An older host may only have an opaque batch. Never infer a mapping by
// index, or consume a key that's absent from this exact snapshot.
export function readableKey({ feed, item }: Ticket) {
  const key = item.session.briefKey;
  const keys = feed.data.briefKeys;
  if (key && Array.isArray(keys) && keys.every(k => typeof k === "string" && k) && keys.includes(key)) return key;
}

// Cards are direct children of Content. Keep scroll events out of React state
// and coalesce storage writes by reader, never by the opaque host-local key.
export function useFleetReader(covered: boolean, layout: string) {
  const viewport = useRef({ top: 0, height: 0 });
  // Remount the measured region on reorder or replacement. Late native events
  // are bound to the previous map and can't give a new brief old coordinates.
  const region = useMemo(() => ({ layout, cards: new Map<string, Measurement>() }), [layout]);
  const check = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => {
    if (covered) return;
    let frame: number | undefined;
    const measure = () => {
      frame = undefined;
      const { top, height } = viewport.current;
      if (height <= 0 || AppState.currentState !== "active") return;
      const batches = new Map<string, Measurement[]>();
      for (const card of region.cards.values()) {
        if (card.seen || card.height <= 0) continue;
        const overlap = Math.min(card.y + card.height, top + height) - Math.max(card.y, top);
        if (!(overlap >= Math.min(card.height, height) / 2)) continue;
        card.seen = true;
        const batch = batches.get(card.reader) ?? [];
        batch.push(card);
        batches.set(card.reader, batch);
      }
      for (const [reader, batch] of batches) {
        void acknowledgeBriefs(reader, batch.map(card => card.key)).catch(() => {
          for (const card of batch) card.seen = false;
        });
      }
    };
    check.current = () => { frame ??= requestAnimationFrame(measure); };
    check.current();
    return () => {
      check.current = undefined;
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  }, [covered, region]);

  function onViewport(top: number, height: number) {
    viewport.current = { top, height };
    check.current?.();
  }
  function onCard(ticket: Ticket) {
    const key = readableKey(ticket);
    if (!key) return;
    const reader = ticket.feed.reader;
    const id = JSON.stringify([reader, key]);
    return (event: LayoutChangeEvent) => {
      const { y, height } = event.nativeEvent.layout;
      const card = region.cards.get(id) ?? { reader, key, seen: false };
      region.cards.set(id, Object.assign(card, { y, height }));
      check.current?.();
    };
  }
  return { layout: region.layout, onViewport, onCard };
}
