import type { CouncilSession } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { ChevronRight, Pause, Play } from "lucide-react";
import { useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ActivityAlerts } from "./Briefs";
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
  const [paused, setPaused] = useState(false);
  const foreground = useSyncExternalStore(watchFocus, focused);
  const motion = t(paused ? "orbit.play" : "orbit.pause");
  // Share one period so the labels never overtake one another. Keep the
  // remaining sessions as stationary, equally accessible shortcuts.
  const planets = sessions?.slice(0, 4) ?? [];
  function shortcut(session: CouncilSession, index: number, moving: boolean) {
    const title = session.title.trim() || session.id;
    return (
      <button
        type="button"
        key={session.id}
        className={moving ? "cc-planet" : "cc-link"}
        style={moving ? { animationDelay: `${-72 * (index / planets.length + 0.08)}s` } : undefined}
        title={title}
        onClick={() => desk.go({ kind: "session", id: session.id })}
      >
        {moving && <span aria-hidden="true" className="cc-planet-orb" />}
        <span dir="auto">{title}</span>
      </button>
    );
  }
  return (
    <section className="cc-orbit" aria-label={t("orbit.tab")} data-moving={visible && foreground && !paused && !!planets.length}>
      <div className="cc-row cc-orbit-tools">
        <ActivityAlerts desk={desk} />
        <button type="button" className="cc-end cc-activity" onClick={() => desk.go({ kind: "activity" })}>
          {t("orbit.details")}
          <ChevronRight size={15} />
        </button>
        {!!planets.length && (
          <button type="button" className="cc-orbit-motion" title={motion} aria-label={motion} onClick={() => setPaused(!paused)}>
            {paused ? <Play size={15} /> : <Pause size={15} />}
          </button>
        )}
      </div>
      <div className="cc-orbit-sky">
        <div className="cc-orbit-core" role="status" aria-atomic="true">
          {sessions
            ? (
                <>
                  <b>{sessions.length}</b>
                  {t("orbit.tab")}
                  {!sessions.length && <p>{t("orbit.empty")}</p>}
                </>
              )
            : <span className="cc-warn">{t("activityUnknown")}</span>}
        </div>
        {planets.map((session, i) => shortcut(session, i, true))}
      </div>
      {sessions && sessions.length > planets.length && (
        <div className="cc-row cc-orbit-more">{sessions.slice(planets.length).map((session, i) => shortcut(session, i, false))}</div>
      )}
    </section>
  );
}
