import { useEffect } from "react";
import { AppShell } from "../components/layout/AppShell";
import {
  installWebviewErrorReporting,
  useTelemetryActivity,
} from "../lib/telemetry";

export function App() {
  useTelemetryActivity();
  useEffect(() => installWebviewErrorReporting(), []);
  return <AppShell />;
}
