/// Shell-only guidance belongs to the tool, not the unconditional approval
/// section: a session without shell cannot request shell permissions.
pub(in crate::tools) fn guidelines() -> Vec<&'static str> {
    let mut rules = vec![
        "Each call starts a fresh shell in the workspace. Keep steps that share cd, variables or functions in one command.",
        "The process status covers the whole script. Exit 0 can hide an earlier failure; a later query can fail after a successful write. Preserve errors, inspect output and check the intended effect. An expected no-match can be normal; ignoring an error or printing success does not make a required step succeed.",
        "For a focused fix, read the known spec and relevant source together; avoid unnecessary probes. Use existing tests and add coverage for gaps. Group related checks; capture expected and actual values on failure. Don't rerun passing checks without a change, uncertainty or a required repeat.",
        "Follow a user-requested script or command-line method when permitted. Scripted writes and redirection have the same sandbox and approval checks as other shell commands.",
        "Sandbox failures return without automatic approval or replay. Permissions do not undo earlier effects. Inspect partial results before retrying; submit only the remaining necessary work. If completion is uncertain, verify it before another write.",
        "For additional filesystem access, request the narrowest supported paths and scope before execution. Give each target a short `reason` explaining why the task needs it. A grant covers one invocation; changed commands or targets require a fresh check. Never combine additional permissions with escalated or silently broaden access.",
        "For background work, redirect both streams and save the process ID in the launch call. Bound every wait: poll for completion, report elapsed time, and stop at the probe limit or tool deadline. Reaching the polling limit does not tell you whether the job succeeded. Check before retrying.",
    ];
    #[cfg(not(target_os = "windows"))]
    {
        rules.push(r#"Example launch: `(cmd; echo $? > run.rc) > run.log 2>&1 & echo $! > run.pid`. Later: `pid=$(cat run.pid) && n=0 && while [ "$n" -lt 12 ] && kill -0 "$pid" 2>/dev/null; do sleep 5; n=$((n+1)); echo "waited $((n*5))s"; done`. Use fresh workspace paths. Check run.log and run.rc; process exit alone does not prove success."#);
        rules.push("With an active macOS/Linux sandbox use shell.additional_permissions: read/write arrays of {path, scope, reason}, up to 8 literal targets total. Scope file is an existing regular file; subtree is an existing directory and descendants. For a new file request its existing parent. Grants cannot override deny rules. If Linux cannot enforce a write-only or nested grant, follow tool feedback; use an approved native file tool for that specific file if available.");
    }
    #[cfg(target_os = "windows")]
    {
        rules.push(r#"Example launch: `$job = Start-Process -FilePath 'app.exe' -RedirectStandardOutput out.log -RedirectStandardError err.log -PassThru -ErrorAction Stop; $job.Id | Set-Content run.pid`. Later: `$jobId = Get-Content run.pid; for ($n=1; $n -le 12; $n++) { if (-not (Get-Process -Id $jobId -ErrorAction SilentlyContinue)) { break }; Start-Sleep 5; Write-Output "waited $($n*5)s" }`. Use fresh workspace paths. Verify the job's result; process exit alone does not prove success. PowerShell reserves $PID."#);
        rules.push("With active Windows write protection use shell.additional_permissions.write: up to 8 literal {path, scope, reason} targets. Scope file is an existing regular file; subtree is an existing directory and descendants. For a new file request its existing parent. There is no shell read grant. If Windows ACLs prevent a grant, follow tool feedback and use an approved native file tool if available. Never drop write protection.");
        rules.push("On Windows PowerShell 5.1 redirection and Out-File default to UTF-16 with a BOM. For UTF-8 use Out-File -Encoding utf8.");
    }
    rules
}
