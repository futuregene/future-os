# Skills

Skills are capability packs for the agent. You do not need to switch conversation modes.

Open **Skills** from the left panel to browse and manage them.

---

## Browsing and installing

The Skills page has two tabs:

- **Installed** — the skills the agent currently has available.
- **All** — the full catalogue you can install from. (This needs an internet connection.)

Use the **category** dropdown and the **search** box to find a skill. Each skill shows its name, description, version, and category. Click **Install** to add one, or **Uninstall** to remove it.

---

## Choosing and restoring skills

Use **All** for current names, versions and categories. For example, search for browser automation, literature search or slide creation. From a terminal, `future skills list --json` shows the catalogue and installation status.

`future init` and `future skills install-builtin` only add missing built-ins with no install or uninstall history. To restore one you removed, install it explicitly from **All** or run `future skills install <name>`.

## Using a skill

Describe the task and the agent can select a relevant installed skill. To request one explicitly, include `/skill-name` in your message, for example `/future-goal` if installed.

Skills use the session's permissions, not a separate safety boundary. Approval depends on the selected mode/rules; the desktop defaults to Full access. See [[Sandbox]] and [[Using FutureOS|Using-FutureOS]].

---

## See also

- [[Using FutureOS|Using-FutureOS]] — the approval mechanism.
- [[CLI (future)|CLI]] — manage skills from the command line.
