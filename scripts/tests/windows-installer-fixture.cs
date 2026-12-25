// Harmless stand-in for both installed executables; never starts a real agent.
using System;
using System.IO;
using System.Diagnostics;
using System.Globalization;
using System.Threading;

internal static class InstallerFixture
{
    private static int Main(string[] args)
    {
#if INSTALLER_NEW
        bool headlessHelp = args.Length == 2 && args[0] == "headless" && args[1] == "--help";
        if (headlessHelp)
        {
            File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "headless-probe.marker"), "invoked");
            if (File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "fail-headless-health")))
            {
                return 5;
            }
        }
        if (((args.Length == 1 && args[0] == "--help") || headlessHelp) &&
            File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "fail-health")))
        {
            return 5;
        }
        // Replacement health probes are independent of cleanup failure markers.
        if (headlessHelp || (args.Length == 1 && (args[0] == "--help" || args[0] == "--version")))
        {
            return 0;
        }
        // Keep the installer payload observably different from the old fixture
        // so rollback tests prove restoration rather than compare equal files.
        if (args.Length == 1 && args[0] == "--fixture-new")
        {
            return 0;
        }
#endif
        if (args.Length == 2 && args[0] == "--hold")
        {
            File.WriteAllText(args[1], "ready");
            Thread.Sleep(Timeout.Infinite);
        }
        if (args.Length == 3 && args[0] == "--hold-agent-lock")
        {
            string stateDirectory = args[2];
            Directory.CreateDirectory(stateDirectory);
            using (var lockFile = new FileStream(Path.Combine(stateDirectory, "agent-instance.lock"),
                FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.ReadWrite))
            {
                lockFile.Lock(0, 1);
                using (var process = Process.GetCurrentProcess())
                {
                    string executable = process.MainModule.FileName.Replace("\\", "\\\\");
                    string futureHome = Directory.GetParent(stateDirectory).FullName.Replace("\\", "\\\\");
                    File.WriteAllText(Path.Combine(stateDirectory, "agent-instance.json"),
                        string.Format(CultureInfo.InvariantCulture,
                            "{{\"pid\":{0},\"executable\":\"{1}\",\"futureHome\":\"{2}\",\"startTimeFiletime\":{3}}}",
                            process.Id, executable, futureHome, process.StartTime.ToFileTimeUtc()));
                }
                File.WriteAllText(args[1], "ready");
                Thread.Sleep(Timeout.Infinite);
            }
        }
        string corrupt = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "corrupt-desktop");
        if (File.Exists(corrupt))
        {
            File.WriteAllText(File.ReadAllText(corrupt).Trim(), "incomplete rollback");
            return 5;
        }
        if (File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "record-launch")))
        {
            File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "recovered.ready"), "ready");
        }
        if ((args.Length == 2 && args[0] == "agent" && args[1] == "--reset-windows-sandbox") ||
            (args.Length == 1 && args[0] == "--reset-windows-sandbox"))
        {
            File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "cleanup-invoked.marker"), "invoked");
        }
        // Simulate a mixed pre-sandbox CLI (clap uses exit 2 for an unknown
        // --reset-windows-sandbox flag) and an arbitrary cleanup failure
        // without touching real sandbox state.
        if (File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "unsupported-cleanup")))
        {
            return 2;
        }
        if (File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "hang-cleanup")))
        {
            Thread.Sleep(Timeout.Infinite);
        }
        if (args.Length >= 2 && args[0] == "computer-use" && args[1] == "stop")
        {
            return 0;
        }
        if (args.Length == 4 && args[0] == "computer-use" && args[1] == "install" && args[2] == "--from")
        {
            // Mirror the installer hook's helper install without touching the
            // real per-user directory: the test points LOCALAPPDATA at a sandbox.
            string localAppData = Environment.GetEnvironmentVariable("LOCALAPPDATA");
            if (string.IsNullOrEmpty(localAppData))
            {
                localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            }
            string helperDir = Path.Combine(localAppData, "FutureOS", "Helpers");
            Directory.CreateDirectory(helperDir);
            File.Copy(args[3], Path.Combine(helperDir, "future-computer-use-helper.exe"), true);
            return 0;
        }
        return File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "fail-cleanup")) ? 1 : 0;
    }
}
