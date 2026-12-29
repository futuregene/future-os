import { createHash } from "node:crypto";
import { createElement, useEffect, type ComponentRef } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Text, TextInput, View } from "react-native";
import { Guide } from "../Guide";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTourKey, type CouncilPreview, type CouncilRequest, type CouncilSnapshot } from "@future-os/remote-protocol";
import { councilScene } from "../../../../shot/mock/council";
import { CouncilSettings } from "../Gate";
import { CouncilScreen } from "../CouncilScreen";
import { Action, Card } from "../ui";
import { AppAlert } from "../../../components/appAlerts";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { useCouncil } from "../useCouncil";

const mockDimensions = { width: 390, height: 812, scale: 1, fontScale: 1 };
jest.mock("react-native", () => new Proxy(jest.requireActual("react-native"), {
  get: (target, key) => key === "useWindowDimensions" ? () => mockDimensions : Reflect.get(target, key),
}));
let mockLanguage = "en";
let response: CouncilSnapshot;
let mockId = 0;
const mockRemote = {
  desktops: [{ desktopId: "mac", pairId: "pair", name: "Studio" }],
  activeDesktopId: "mac", credentials: { expectedDesktopId: "mac", pairId: "pair" }, selectedSessionId: "", draft: false,
  connectionPresentation: { level: "connected" }, closeConversation: jest.fn(), reconnect: jest.fn(), takeControl: jest.fn(),
  workspaces: [{ name: "Studio files", path: "editorial", archived: false }], phase: "ready", desktopReadable: true, desktopOnline: true, desktopSettingsRevision: 1,
  capabilities: new Set<string>(), presence: { control: "active" },
  councilRequest: jest.fn<Promise<CouncilSnapshot>, [string, CouncilRequest]>(),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote, DesktopScope: ({ children }: { children: unknown }) => children }));
jest.mock("../../../components/useAppDialog", () => ({ useAppDialog: () => ({
  alert: jest.requireActual("../../../components/appAlerts").AppAlert.alert, dialog: null,
}) }));
jest.mock("../../../remote/codec", () => ({ randomId: () => `id-${++mockId}` }));
jest.mock("react-i18next", () => ({ useTranslation: () => ({ i18n: { get language() { return mockLanguage; } } }) }));
jest.mock("react-native-safe-area-context", () => ({ useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }) }));
jest.mock("lucide-react-native", () => Object.fromEntries("Search Quote ArrowDown CornerUpLeft Send FileText Bookmark CircleArrowUp Check ChevronDown ChevronRight ChevronLeft Ellipsis X Activity ArrowUp Folder Plus ListTodo RefreshCw Archive Mountain PackageOpen Bot CircleHelp Clock FileCheck Inbox MessagesSquare ShieldAlert TriangleAlert Trash2".split(" ").map(name => [name, name])));
let tree: ReactTestRenderer;
const api = mockRemote.councilRequest;
const messages = () => tree.root.findAllByType(Text).map(node => node.props.children).flat().join(" ");
const action = (label: string) => tree.root.findAllByType(Action).find(row => row.props.label === label)!;
const field = (label: string) => tree.root.findAllByType(TextInput).find(row => row.props.accessibilityLabel === label)!;
const flush = async () => { await act(async () => { jest.advanceTimersByTime(1); }); };
const mount = async (component: ReturnType<typeof createElement>) => {
  await act(async () => { tree = create(component); });
  await flush(); await flush();
};
const props = { onSettings: jest.fn(), desktopId: "mac", onBack: jest.fn(), onOpenSession: jest.fn(), onSwitch: jest.fn(), renderChat: jest.fn() };
beforeEach(async () => {
  jest.useFakeTimers();
  await AsyncStorage.clear();
  await AsyncStorage.setItem(councilTourKey, "1");
  response = councilScene(false);
  props.onOpenSession.mockReset().mockResolvedValue(undefined);
  props.renderChat.mockReset().mockImplementation(action => action);
  mockRemote.closeConversation.mockReset().mockImplementation(() => { mockRemote.selectedSessionId = ""; });
  mockRemote.selectedSessionId = "";
  mockRemote.activeDesktopId = "mac";
  mockRemote.credentials = { expectedDesktopId: "mac", pairId: "pair" };
  mockRemote.connectionPresentation.level = "connected";
  mockRemote.draft = false;
  mockRemote.reconnect.mockReset().mockResolvedValue(undefined);
  mockRemote.takeControl.mockReset().mockResolvedValue(undefined);
  props.onBack.mockClear();
  props.onSettings.mockClear();
  props.onSwitch.mockClear();
  mockLanguage = "en";
  mockDimensions.width = 390; mockDimensions.fontScale = 1;
  mockRemote.capabilities = new Set(["council_v1"]);
  mockRemote.desktopOnline = mockRemote.desktopReadable = true;
  mockRemote.presence.control = "active";
  mockRemote.phase = "ready";
  api.mockReset().mockImplementation(async (_, request) => {
    if ("requestId" in request) return { ...response, receipt: { requestId: request.requestId, status: request.op === "answer" || request.op === "submit" ? "accepted" : "saved" } };
    return response;
  });
});
afterEach(() => {
  if (tree) act(() => tree.unmount());
  jest.restoreAllMocks();
  jest.useRealTimers();
});

const press = async (label: string) => {
  const row = tree.root.findAll(x => x.props.accessibilityLabel === label && typeof x.props.onPress === "function")[0];
  if (!row) throw new Error(`Missing control: ${label}`);
  await act(async () => row.props.onPress());
};
let controller: ReturnType<typeof useCouncil>;
const check = async () => {};
function Harness({ online = true }: { online?: boolean }) {
  const current = useCouncil("mac", "shot", online, api, undefined, check);
  useEffect(() => { controller = current; }, [current]);
  return null;
}
const answer = { op: "answer" as const, sessionId: "cover", questionId: "cover-1", selectedIds: ["pine"], text: "hold" };
async function openCard(title: string) {
  const row = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === title))!;
  await act(async () => row.props.onPress());
}
async function pick(label: string, ...ids: string[]) {
  await press(label);
  for (const id of ids) await act(async () => tree.root.findByType(SelectionSheet).props.onSelect(id));
  const sheet = tree.root.findAllByType(SelectionSheet)[0];
  if (sheet) await act(async () => sheet.props.onClose());
}
async function compose(text: string) {
  await mount(createElement(CouncilScreen, props));
  await act(async () => field("Local draft").props.onChangeText(text));
  await press("Review target and content");
}

function proof(id: string, title: string, content: string): CouncilPreview {
  return { workId: "proof", revision: 2, runId: "proof-run", id, title, mime: "text/plain", content, digest: createHash("sha256").update(content).digest("hex") };
}
const a = proof("a".repeat(64), "First", "First revision");
const b = proof("b".repeat(64), "Second", "Second revision");
function setupProof(bound: boolean) {
  const entry = response.entries[0]!;
  entry.artifacts = [a, b].map(({ id, title }) => ({ id, title }));
  if (bound) { entry.artifactId = a.id; entry.artifactDigest = a.digest; }
  else { entry.status = "accepted"; delete entry.buildId; }
  return entry;
}

// Feed real anchor refs the measurements that native layout would provide.
// The layer is intentionally offset in its window, not rooted at (0, 0).
export function layoutTour(width = 320, height = 640) {
  const guide = tree.root.findByType(Guide).props.guide;
  const layer = tree.root.findAllByType(View).find(node => node.props.testID === "council-tour")!;
  const measure = (view: ComponentRef<typeof View>, x: number, y: number, w: number, h: number) => {
    const read = jest.fn((done: Parameters<ComponentRef<typeof View>["measureInWindow"]>[0]) => done(x + 18, y + 11, w, h));
    view.measureInWindow = read;
    return read;
  };
  const overlay = measure(layer.instance, 0, 0, width, height);
  const anchors = guide.anchors;
  const start = measure(anchors.start.current, 54, 39, 94, 28);
  measure(anchors.compose.current, 12, height - 149, width - 24, 56);
  measure(anchors.brief.current, 12, height - 89, 92, 48);
  measure(anchors.project.current, width / 2 - 46, height - 89, 92, 48);
  measure(anchors.watch.current, width - 104, height - 89, 92, 48);
  measure(anchors.more.current, width - 54, 29, 48, 48);
  const resize = () => act(() => { layer.props.onLayout(); });
  resize();
  return { layer, overlay, start, resize, anchors };
}

export const settings = () => createElement(CouncilSettings, { desktopId: "mac" });
const screen = () => createElement(CouncilScreen, props);
const update = async () => { await act(async () => tree.update(screen())); };
const input = async (label: string, text: string) => { await act(async () => field(label).props.onChangeText(text)); };
const tab = async (index: number) => {
  await act(async () => tree.root.findAll(n => n.props.accessibilityRole === "tab" && !!n.props.onPress)[index]!.props.onPress());
};
const more = (id: string) => pick("More", id);
function dialogs() {
  const alert = jest.spyOn(AppAlert, "alert").mockImplementation(() => {});
  return async (text = "Studio") => {
    const args = alert.mock.calls.at(-1)!;
    expect(args[1]).toContain(text);
    await act(async () => args[2]![1]!.onPress!());
  };
}
const mutations = () => api.mock.calls.map(([, req]) => req).filter(req => "requestId" in req);

function rasterProof(bytes: Buffer, mime: CouncilPreview["mime"]): CouncilPreview {
  return { ...a, mime, content: bytes.toString("base64"), digest: createHash("sha256").update(bytes).digest("hex") };
}

function setLanguage(next: string) { mockLanguage = next; }
function setResponse(next: CouncilSnapshot) { response = next; }

export {
  mockRemote, mockDimensions, response, setResponse, setLanguage, tree, api,
  messages, action, field, flush, mount, props, press,
  controller, Harness, answer, openCard, pick, compose, proof,
  a, b, setupProof, screen, update, input, tab,
  more, dialogs, mutations, rasterProof,
};
