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
        {planets.map((session, i) => shortcut(session, i, true))}
      </div>
      {sessions && sessions.length > planets.length && (
        <div className="cc-row cc-orbit-more">{sessions.slice(planets.length).map((session, i) => shortcut(session, i, false))}</div>
      )}
    </section>
  );
}
