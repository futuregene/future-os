/*
 * Flush a coverage profile when a long-running harness is stopped by a signal.
 *
 * A server-shaped test harness never returns: it accepts until something stops
 * it, and the runner stops it with SIGTERM (see
 * `scripts/measure/measure-sync-browser.py`, which waits on the probe and then
 * terminates it). The LLVM profile runtime writes its `.profraw` from the exit
 * chain, so a process killed by the default SIGTERM disposition leaves an empty
 * profile and the harness's own lines are unmeasurable — for a reason that has
 * nothing to do with the harness.
 *
 * Two routes do not work, measured on macOS/arm64 with rustc 1.99.1:
 *   - continuous mode (`LLVM_PROFILE_FILE=...-%c.profraw`, also with
 *     `LLVM_PROFILE_SYNC_INTERVAL_SECONDS=5`) leaves a file that merges to 0 %;
 *   - calling `__llvm_profile_write_file()` from here cannot bind: the runtime
 *     keeps it local (`nm` reports `t ___llvm_profile_write_file`).
 *
 * Calling `exit` does work: it runs the same atexit chain a normal exit runs.
 * Nothing in the binary, the harness or its assertions changes, so the counts
 * are exactly the code that ran.
 *
 *   cc -shared -undefined dynamic_lookup -o flush.dylib flush-profile-on-term.c   # macOS
 *   cc -shared -fPIC -o flush.so flush-profile-on-term.c                           # Linux
 *
 *   DYLD_INSERT_LIBRARIES=$PWD/flush.dylib LLVM_PROFILE_FILE=... <test binary> ...  # macOS
 *   LD_PRELOAD=$PWD/flush.so             LLVM_PROFILE_FILE=... <test binary> ...  # Linux
 *
 * Then SIGTERM the process as the runner would, and merge the profile with the
 * rest of the measurement. Invoke with `RUST_MIN_STACK` set for the harness if
 * it needs it; this has no effect on that.
 */
#include <signal.h>
#include <stdlib.h>

static void on_term(int signal_number) {
    (void)signal_number;
    exit(0);
}

__attribute__((constructor)) static void install(void) {
    signal(SIGTERM, on_term);
    signal(SIGINT, on_term);
}
