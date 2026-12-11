// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

const connectTicket = vi.fn<(id: string) => Promise<string>>();
const terminalServer = vi.fn<() => Promise<string>>();
const connectUrl = vi.fn((server: string, id: string) => `ws://${server}/${id}`);
const updateTerminal = vi.fn<(id: string, size: unknown) => Promise<void>>();

vi.mock("./client", () => ({
  connectTicket: (id: string) => connectTicket(id),
  connectUrl,
  terminalServer: () => terminalServer(),
  updateTerminal: (id: string, size: unknown) => updateTerminal(id, size),
}));

/**
 * The loopback transport's frame rule: a type byte decides, never the payload.
 *
 * That is what lets a shell's output start with NUL (a real byte a program
 * writes) without the client reading it as a control header, and it is why an
 * unknown kind has to be dropped rather than guessed at — typing a header into
 * the user's shell is not a recoverable mistake.
 */
class FakeSocket extends EventTarget {
  static readonly OPEN = 1;
  static readonly CLOSED = 3;
  static readonly CLOSING = 2;
  static last: FakeSocket;

  binaryType = "";
  readyState = FakeSocket.OPEN;
  readonly sent: unknown[] = [];
  closedWith: number | undefined;

  constructor(readonly url: string) {
    super();
    FakeSocket.last = this;
  }

  send(data: unknown) {
    this.sent.push(data);
  }

  close(code?: number) {
    this.closedWith = code;
    this.readyState = FakeSocket.CLOSED;
    this.dispatchEvent(new Event("close"));
  }

  /** What the server does: one WebSocket message, one frame. */
  deliver(...bytes: number[]) {
    this.dispatchEvent(new MessageEvent("message", { data: Uint8Array.from(bytes).buffer }));
  }
}

const handlers = {
  onBytes: vi.fn<(bytes: Uint8Array) => void>(),
  onClose: vi.fn<(code: number) => void>(),
  onMeta: vi.fn<(meta: unknown) => void>(),
  onMissing: vi.fn(),
  onOpen: vi.fn(),
  onText: vi.fn<(text: string) => void>(),
};

beforeEach(() => {
  vi.clearAllMocks();
  connectTicket.mockResolvedValue("ticket");
  terminalServer.mockResolvedValue("127.0.0.1:9");
  updateTerminal.mockResolvedValue(undefined);
  (globalThis as Record<string, unknown>).WebSocket = FakeSocket;
});

async function open() {
  const { localTransport } = await import("./localTransport");
  const link = await localTransport.open("t-1", 0, handlers, new AbortController().signal);
  return { link, socket: FakeSocket.last };
}

describe("the loopback terminal transport", () => {
  it("reads the frame kind from the type byte, not from the payload", async () => {
    const { socket } = await open();
    socket.dispatchEvent(new Event("open"));
    expect(handlers.onOpen).toHaveBeenCalledTimes(1);

    // PTY output that begins with NUL is still output.
    socket.deliver(0x01, 0x00, 0x68);
    expect([...handlers.onBytes.mock.calls[0]![0]]).toEqual([0x00, 0x68]);

    socket.deliver(0x00, ...new TextEncoder().encode(JSON.stringify({ cursor: 4 })));
    expect(handlers.onMeta).toHaveBeenCalledWith({ cursor: 4 });

    // A kind this client does not know is dropped: one byte would otherwise be
    // typed into the shell as its own header.
    handlers.onBytes.mockClear();
    socket.deliver(0x07, 0x68, 0x69);
    expect(handlers.onBytes).not.toHaveBeenCalled();
    expect(handlers.onMeta).toHaveBeenCalledTimes(1);
  });

  it("sends bytes only on an open socket and reports the exit code it closed with", async () => {
    const { localTransport } = await import("./localTransport");
    const { link, socket } = await open();

    link.write("ls");
    expect(socket.sent).toHaveLength(1);

    link.close();
    expect(socket.closedWith).toBeTypeOf("number");
    // Already closing: a second close is not another handshake.
    link.close();
    expect(socket.closedWith).toBeTypeOf("number");
    // A closed socket takes no keystrokes; they are not buffered behind it.
    link.write("a");
    expect(socket.sent).toHaveLength(1);

    await localTransport.resize("t-1", 80, 24);
    expect(updateTerminal).toHaveBeenCalledWith("t-1", { cols: 80, rows: 24 });
  });
});
