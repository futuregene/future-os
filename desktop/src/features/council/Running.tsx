import type { CouncilSession } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import "./running.css";

function watchFocus(notify: () => void) {
  window.addEventListener("focus", notify);
  window.addEventListener("blur", notify);
  return () => {
    window.removeEventListener("focus", notify);
    window.removeEventListener("blur", notify);
  };
}

const focused = () => document.hasFocus();

export function Running({ desk, sessions, visible }: { desk: Desk; sessions?: CouncilSession[]; visible: boolean }) {
  const { t } = useTranslation("council");
  const foreground = useSyncExternalStore(watchFocus, focused);
  // Balance the rings so a ninth session doesn't orbit alone.
  const planets = sessions ?? [];
  const count = Math.ceil(planets.length / 8);
  const tracks = Array.from({ length: count }, (_, i) => planets.slice(
    Math.floor(i * planets.length / count),
    Math.floor((i + 1) * planets.length / count),
  ));
  function planet(session: CouncilSession, phase: number) {
    const title = session.title.trim() || session.id;
    return (
      <button
        type="button"
        key={session.id}
        className="cc-planet"
        style={{ animationDelay: `${-72 * phase}s` }}
        title={title}
        onClick={() => desk.go({ kind: "session", id: session.id })}
      >
        <span aria-hidden="true" className="cc-planet-orb" />
        <span dir="auto">{title}</span>
      </button>
    );
  }
  return (
    <section className="cc-orbit" aria-label={t("orbit.tab")} data-moving={visible && foreground && !!planets.length}>
      <div className="cc-orbit-sky">
        <div className="cc-orbit-core" role="status" aria-atomic="true">
          <button type="button" title={t("orbit.details")} onClick={() => desk.go({ kind: "activity" })}>
            {sessions
              ? (
                  <>
                    <b>{sessions.length}</b>
                    {t("orbit.tab")}
                  </>
                )
              : <span className="cc-warn">{t("activityUnknown")}</span>}
          </button>
          {sessions?.length === 0 && <p>{t("orbit.empty")}</p>}
        </div>
        {tracks.map((track, ring) => (
          <div className="cc-orbit-track" key={track[0]!.id}>
            {track.map((session, i) => planet(session, (i + (ring % 2) * 0.5) / track.length + 0.08))}
          </div>
        ))}
      </div>
    </section>
  );
}
