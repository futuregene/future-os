import type { TimelineItem } from "../../../../remote/types";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Text } from "react-native";
import { TimelineCard } from "../TimelineCard";

jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) =>
      (values ? `${key}:${JSON.stringify(values)}` : key),
    i18n: { language: "en" },
  }),
}));
jest.mock("lucide-react-native", () => ({
  Check: () => null,
  CircleAlert: () => null,
  Copy: () => null,
  GitBranch: () => null,
}));
jest.mock("expo-clipboard", () => ({ setStringAsync: () => Promise.resolve() }));
jest.mock("../../../../components/MarkdownText", () => ({ MarkdownText: "MarkdownText" }));
jest.mock("../../../../components/imageGallery", () => ({
  createImageGallery: () => ({ images: [] }),
  ImageGalleryContext: ({ children }: { children: unknown }) => children,
}));
jest.mock("../../../../components/ChoiceCard", () => ({ ChoiceCardAnswerProvider: "ChoiceCardAnswerProvider" }));
jest.mock("../useCopyState", () => ({ useCopyState: () => ({ copied: false, copy: () => {} }) }));

describe("automatic Persistent Mode rounds", () => {
  let tree: ReactTestRenderer | undefined;

  afterEach(() => {
    if (tree) act(() => tree!.unmount());
    tree = undefined;
  });

  test("a user-role auto round draws a divider, not a prompt bubble", () => {
    const item: TimelineItem = {
      id: "m_auto",
      kind: "message",
      role: "user",
      text: "<persistent_round>\nPersistent Mode is active",
      persistentAutoRound: 2,
    };
    act(() => {
      tree = create(createElement(TimelineCard, { item, isLatestAssistant: false }));
    });
    const labels = tree!.root.findAllByType(Text).map(node => node.props.children);
    expect(labels).toContain("chat.persistentAutoRound:{\"round\":2}");
    expect(JSON.stringify(tree!.toJSON())).not.toContain("<persistent_round>");
  });
});
