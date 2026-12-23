import type {
  RemoteAvailableSkill,
  RemotePeer,
  RemoteSkillInfo,
} from "./remotePeerClient";
import { Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";
import { getLanguage } from "../../i18n";
import { errorMessage } from "../../lib/errors";
import { SettingsList, SettingsRow } from "../settings/SettingsPrimitives";
import {
  installRemoteSkill,
  listRemoteAvailableSkills,
  listRemoteInstalledSkills,
  localizedSkill,
  uninstallRemoteSkill,
} from "./remotePeerClient";

/**
 * The skills on another computer, and the two things one can do about them.
 *
 * Manageable rather than summarised because installing a skill is exactly the
 * kind of errand that makes "go to that machine" unreasonable: the user is
 * already looking at it from here.
 *
 * Changes are followed by a re-read of *both* lists rather than an optimistic
 * edit: installing moves a row from one list to the other, and which version the
 * host ended up with is its answer to give.
 */
export function RemoteSkillsPanel({
  available = true,
  peer,
}: {
  /** False while the host is unreachable, so nothing is offered that cannot land. */
  available?: boolean;
  peer: RemotePeer;
}) {
  const { t } = useTranslation("remotePeer");
  const [market, setMarket] = useState(false);
  const [query, setQuery] = useState("");
  const [marketUnavailable, setMarketUnavailable] = useState(false);
  const [installed, setInstalled] = useState<RemoteSkillInfo[]>([]);
  const [catalogue, setCatalogue] = useState<RemoteAvailableSkill[]>([]);
  const [loading, setLoading] = useState(true);
  const [busySkill, setBusySkill] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const [mine, theirs] = await Promise.all([
        listRemoteInstalledSkills(peer.desktopId),
        // A host with no catalogue still has its installed list, so one failure
        // must not blank the other.
        listRemoteAvailableSkills(peer.desktopId).catch(() => null),
      ]);
      setInstalled(mine);
      setMarketUnavailable(theirs === null);
      setCatalogue(theirs ?? []);
      setError(null);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setLoading(false);
    }
  }, [peer.desktopId]);

  useEffect(() => {
    setLoading(true);
    void refresh();
  }, [refresh]);

  async function change(skillId: string, work: () => Promise<unknown>) {
    setBusySkill(skillId);
    setError(null);
    try {
      await work();
      await refresh();
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setBusySkill(null);
    }
  }

  const language = getLanguage();
  // Only what the host does not already have: a catalogue entry that is already
  // installed would be a second Install button for something that is there.
  const installable = catalogue.filter(
    skill => !installed.some(mine => mine.id === skill.id),
  );
  const catalogueById = useMemo(
    () => new Map(catalogue.map(skill => [skill.id, skill] as const)),
    [catalogue],
  );

  /**
   * A row's text in the app's language, for either list.
   *
   * An installed row is described by its own `SKILL.md`, and a package built from
   * the repository carries only the English `description` — no `name_zh`, no
   * `description_zh`. The host's catalogue has both for the same id, so the
   * translation is taken from there first and the skill's own text is the
   * fallback. Without this the installed half of the page read in English while
   * the installable half beside it read in Chinese, which looked like the
   * translations were missing rather than being somewhere else. The phone merges
   * the two lists the same way (and the local Skills page does as well).
   */
  function localized(skill: RemoteSkillInfo | RemoteAvailableSkill) {
    const entry = catalogueById.get(skill.id);
    return localizedSkill({
      ...skill,
      nameZh: skill.nameZh || entry?.nameZh,
      descriptionZh: skill.descriptionZh || entry?.descriptionZh,
    }, language);
  }

  const needle = query.trim().toLowerCase();
  const rows = (market ? installable : installed).filter((skill) => {
    const text = localized(skill);
    return `${skill.id} ${skill.name} ${text.name} ${text.description}`.toLowerCase().includes(needle);
  });

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-3">
        <div className="inline-flex gap-1 rounded-lg bg-surface-subtle p-0.5">
          {[false, true].map(isMarket => (
            <button
              aria-pressed={market === isMarket}
              className="rounded-md px-3 py-1.5 text-xs font-medium text-ink-soft hover:text-ink aria-pressed:bg-surface aria-pressed:text-ink aria-pressed:shadow-xs"
              key={String(isMarket)}
              onClick={() => setMarket(isMarket)}
              type="button"
            >
              {t(isMarket ? "skillsMarket" : "skillsInstalled")}
              {!loading && !(isMarket && marketUnavailable) && (
                <span className="ml-2 text-ink-muted tabular-nums">{isMarket ? installable.length : installed.length}</span>
              )}
            </button>
          ))}
        </div>
        <div className="relative min-w-0 flex-[1_1_15rem]">
          <Search aria-hidden className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-ink-muted" />
          <TextInput
            aria-label={t("skillsSearch")}
            className="pl-9"
            onChange={event => setQuery(event.target.value)}
            placeholder={t("skillsSearch")}
            type="search"
            value={query}
          />
        </div>
      </div>
      {error && <p className="text-xs text-danger" role="alert">{error}</p>}
      {loading && <p className="text-xs text-ink-muted">{t("skillsLoading")}</p>}
      {!loading && !error && rows.length === 0 && (
        <p className="text-sm text-ink-muted">
          {market && marketUnavailable
            ? t("skillsMarketUnavailable")
            : needle ? t("skillsNoMatch") : t(market ? "skillsNoMore" : "skillsNoneInstalled")}
        </p>
      )}
      {rows.length > 0 && (
        <SettingsList>
          {rows.map((skill) => {
            const text = localized(skill);
            const action = t(market ? "skillsInstall" : "skillsRemove");
            return (
              <SettingsRow
                compact
                description={<span className="wrap-anywhere">{text.description}</span>}
                key={skill.id}
                title={<span className="wrap-anywhere">{text.name}</span>}
              >
                <Button
                  aria-label={`${action} · ${text.name}`}
                  className={market ? undefined : "text-ink-muted hover:text-danger"}
                  disabled={!available || busySkill !== null}
                  onClick={() => void change(skill.id, () => market
                    ? installRemoteSkill(peer.desktopId, skill.id, skill.latestVersion ?? "")
                    : uninstallRemoteSkill(peer.desktopId, skill.id))}
                  size="sm"
                  variant={market ? "secondary" : "ghost"}
                >
                  {busySkill === skill.id ? t("skillsWorking") : action}
                </Button>
              </SettingsRow>
            );
          })}
        </SettingsList>
      )}
    </div>
  );
}
