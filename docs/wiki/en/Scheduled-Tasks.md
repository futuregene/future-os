# Scheduled tasks

Open **Scheduled tasks** in the desktop sidebar to run a prompt or a command on a schedule. Desktop or `future host` must be running to execute it. A phone or CLI can manage tasks but does not execute them.

> **Both actions run with full permission, without asking for approval.** The working directory sets the starting location, not a sandbox. Only schedule work you trust to run unattended.

## Create a task

Choose **New scheduled task**, name it and select one action:

| Action | What to supply | What the run records |
|---|---|---|
| Prompt | Instructions, model and thinking level. The form defaults to Chat; choose Workspace to work in a particular directory. | A conversation, the prompt version and the answer. Model usage may incur charges. |
| Command | A shell command, working directory and optional timeout (default one hour). | Exit code, standard output and errors. No model call or conversation. A nonzero exit or timeout fails the run. |

Commands run through `sh -c` on macOS/Linux and `cmd /C` on Windows. Use the host's shell syntax and paths, not the phone's.

For prompts, start a new conversation per run or reuse one to continue earlier work. Only new conversations can be deleted automatically after each run. The saved answer remains in the run history.

## Choose when to run

- **Once** on a specified date, **at an interval** (such as 30 seconds or two hours), or **daily, weekly, monthly or yearly**. A missing calendar day falls on the month's last day: April 30 for a monthly task set to the 31st.
- **Time zone** is saved with the schedule. If omitted, the host resolves its zone when saving, falling back to `Asia/Shanghai`. Changing the machine's zone later does not move the schedule.
- The desktop and phone forms require a schedule for a new task. Existing manual tasks can stay manual. The CLI also accepts `--manual`, the default when no trigger is supplied.

Save the task. Disable it to suspend scheduled runs without deleting it. If the host was closed, it checks overdue tasks on return; it does not replay every missed interval. A task never runs two copies of itself concurrently.

## Run and inspect from the CLI

Example for a Unix shell, from the project directory:

```bash
future task add --name "Daily review" --prompt "Review new issues" \
  --cwd "$PWD" --daily --time 09:00 --timezone Asia/Shanghai
future task show "Daily review"
future task run "Daily review" --wait
future task runs "Daily review"
```

`run` requests an extra run. Use `future task output <run-id>` with the ID from `runs`. For prompt revisions use `future task prompt log`, `apply` or `revert`. See [[CLI|CLI]] for a command task and the two timeout settings, and [[Approvals and sandboxing|Sandbox]] for permission modes.
