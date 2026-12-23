import type { StreamingMarkdownWorkerRequest } from "./streamingMarkdownWorkerProtocol";
import { createStreamingMarkdownWorkerResponder } from "./streamingMarkdownWorkerProtocol";

export type {
  LegacyStreamingMarkdownWorkerRequest,
  LegacyStreamingMarkdownWorkerResponse,
  StreamingMarkdownAppendRequest,
  StreamingMarkdownBlocksResponse,
  StreamingMarkdownFinalizeRequest,
  StreamingMarkdownInitRequest,
  StreamingMarkdownResyncResponse,
  StreamingMarkdownWorkerRequest,
  StreamingMarkdownWorkerResponse,
} from "./streamingMarkdownWorkerProtocol";

const workerScope = globalThis as unknown as {
  onmessage: ((event: MessageEvent<StreamingMarkdownWorkerRequest>) => void) | null;
  postMessage: (message: unknown) => void;
};

const respond = createStreamingMarkdownWorkerResponder();

workerScope.onmessage = (event: MessageEvent<StreamingMarkdownWorkerRequest>) => {
  workerScope.postMessage(respond(event.data));
};
