import { useCallback, useLayoutEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from "react";
import type { TFunction } from "i18next";
import { File } from "expo-file-system";
import { classifyNatsError } from "@future-os/remote-client/natsErrors";
import { readableDeviceName } from "../../remote/deviceName";
import { mimeFor } from "../../remote/files";
import { samePromptAttachments } from "../../remote/promptAttachments";
import { useRemote } from "../../remote/RemoteContext";
import type { MobileAttachment, SessionReferenceMap, TimelineItem } from "../../remote/types";
import { expandSessionReferences } from "./sessionCompletion";
import { useCommittedRef } from "../../lib/useCommittedRef";
import { useConversationOperation } from "./useConversationOperation";
import { probeMark, probeNoteLinkIssue, probeStart } from "../../remote/sendTiming";
import { showToast } from "./utils";

type Remote = ReturnType<typeof useRemote>;

/** What one send carries beyond its text. */
export interface SendMessageIntent {
  /**
   * What this send means if the session still has a run in flight
   * (`enqueue_coalescing`: hold it and run it at the turn boundary).
   *
   * Named by the caller for the sends whose *own meaning* is queueing — the
   * "hand it to the session" rows of the send sheet, and the interrupt that
   * follows the same hand-over. Deriving it from this screen's `streaming` flag
   * instead makes the policy depend on a projection: a flag that has already
   * flipped (the stop's terminal landed, the run row on the host not yet) sends
   * with no policy at all, and the host refuses the prompt with `session_busy`
   * — the interrupt worked and the paragraph is still in the field.
   */
  busyPolicy?: string;
  /** The request identity a re-attempt already minted (see usePromptOutbox). */
  commandId?: string;
}

export interface SendDeliveryState {
  status: "idle" | "sending" | "unknown" | "delivered" | "refused";
  commandId?: string | null;
}

const IDLE_DELIVERY: SendDeliveryState = { status: "idle" };

interface UnknownDelivery {
  commandId: string;
  draftValue: string;
  text: string;
  attachments: MobileAttachment[];
  busyPolicy?: string;
}

export interface SendMessageApi {
  /**
   * Send the composer's message. `override` sends an explicit text instead —
   * used after composing a skill command, where the value is not yet in state
   * (reading `message` in the same tick would send the pre-composition text).
   *
   * Resolves whether the session took it, so a caller that does something else
   * afterwards on the strength of that send — ending the run — can tell a
   * delivery from a refusal that only restored the draft.
   */
  send: (override?: string, intent?: SendMessageIntent) => Promise<boolean>;
  /** Delivery of the last send: unknown means the request may have reached the desktop. */
  delivery: SendDeliveryState;
  /** Reconcile an unknown delivery under its existing command id; never mints a new one. */
  checkDelivery: () => Promise<boolean>;
  retryMessage: (item: TimelineItem) => void;
  continueMessage: (item: TimelineItem) => void;
  /** Fork the conversation at a settled reply's turn and open the child. */
  forkMessage: (item: TimelineItem) => void;
}

export type FailureText = { key: string; params?: Record<string, unknown> };

/**
 * What a send means while this conversation is still answering.
 *
 * `enqueue_coalescing` is the Agent's own answer: hold the prompt on a durable
 * receipt and run it at the turn boundary, folding consecutive ones into one
 * run. The phone used to keep that queue itself, which made it a copy of the
 * session's list that only this device could see (and lost on an uninstall).
 */
export const QUEUED_SEND_POLICY = "enqueue_coalescing";

/**
 * Say what actually happened instead of one catch-all sentence.
 *
 * "Message failed to send" was covering four different things — the desktop
 * refusing because a run is still in flight, this device having no connection,
 * a reply that can no longer be continued, and a genuine send fault — so the
 * only thing a reader could do with it was guess. Everything the clients can
 * recognize gets its own line now; the unknown remainder keeps the old one.
 * The send queue and a failed manual send both report through this, so the
 * wording of "the desktop is busy" is one sentence rather than two.
 */
/**
 * What a file that never got there means, when the failure was about the file.
 *
 * A prompt with attachments fails in three places, and only the last is the
 * prompt. The phone reads its own copy back, the desktop takes the upload and
 * then claims it for the conversation, and either can refuse. Every one of those
 * arrived as "message failed to send", which points at the words instead — and on
 * the one path that adds files to a waiting message it also read as a send fault
 * for a message whose words were fine. The desktop answers most of these in prose
 * rather than in a code, so the phrases are matched, as the queue's own refusals
 * already are.
 *
 * Null means the failure was not about the files, and the caller keeps looking.
 */
function attachmentFailureText(code: string): FailureText | null {
  // The phone's own copy: a camera or a conversion left a temp file that is empty
  // or gone by the time the transfer reads it back, or the desktop could not
  // decode the bytes it received.
  if (code === "attachment_read_stalled"
    || code.includes("Unreadable image")
    || code.includes("Undecodable image"))
    return { key: "chat.attachmentUnreadable" };
  if (code === "upload_chunk_failed"
    || code === "invalid_upload_chunk_size"
    || code === "download_chunk_failed"
    || code.includes("Upload expired or does not exist")
    || code.includes("uploaded attachment expired")
    || code.includes("An attachment is still uploading")
    || code.includes("Upload is incomplete")
    || code.includes("same attachment cannot be added twice"))
    return { key: "chat.attachmentUploadFailed" };
  // The desktop's quotas, said with its own numbers. The phone counts the same
  // few, so reaching one of these means the two disagreed about a file — the
  // sentence names the limit rather than pretending the send faulted.
  if (code.includes("10 MiB") || code.includes("10 MB"))
    return { key: "attachment.errors.attachment_file_too_large" };
  if (code.includes("20 MiB") || code.includes("20 MB"))
    return { key: "attachment.errors.attachment_total_size" };
  if (/at most \d+ attachments?/.test(code))
    return { key: "attachment.errors.attachment_count" };
  if (/at most \d+ images?/.test(code))
    return { key: "attachment.errors.attachment_image_count" };
  return null;
}

export function sendFailureText(error: unknown, holder: string | undefined): FailureText {
  const code = error instanceof Error ? error.message : "";
  // `superseded` is the desktop refusing because another device holds it. The
  // composer's own notice says so while the pointer already reads standby; this
  // branch is the race — control moved a moment ago.
  if (code === "superseded")
    return holder
      ? { key: "chat.standbyCannotSend", params: { name: holder } }
      : { key: "chat.standbyCannotSendUnknown" };
  if (code.includes("session_busy")) return { key: "chat.sessionBusy" };
  if (code.includes("continue_unavailable")) return { key: "chat.continueUnavailable" };
  if (code.includes("session_not_on_desktop")) return { key: "chat.sessionNotOnDesktop" };
  if (code === "send_compacting") return { key: "chat.compacting" };
  if (code === "prompt_too_large") return { key: "chat.promptTooLarge" };
  if (code === "send_busy") return { key: "chat.sendInFlight" };
  // A desktop that takes no files at all. The composer's paperclip is disabled
  // for this, so the path that reaches here is a file sent anyway (a waiting
  // row's "+", or a draft that outlived the connection it was written on), and
  // "message failed to send" names neither the cause nor the fix.
  if (code === "attachment_unsupported_desktop")
    return { key: "chat.attachmentsUnsupported" };
  // A waiting message that left the queue while the reader was changing it: it
  // started at the turn boundary, or a burst of them folded into the turn ahead.
  // Changing a waiting row's files is a cancel and a re-send, so the cancel is
  // what says this — the desktop's own words, or the Agent's code on a host that
  // forwards it.
  if (code.includes("run_not_queued") || code.includes("is not queued"))
    return { key: "chat.queue.rowGone" };
  // Nothing leaves this device without the pairing: that is a connection
  // problem, not something wrong with what the user typed — and a request that
  // timed out or lost its socket is the same story.
  if (code === "not_connected" || code === "pairing_changed"
    || code === "remote_access_changed") return { key: "chat.sendOffline" };
  // The link is up but the paired desktop has not proven it is there (its presence
  // lapsed, or it said its Agent is unavailable): the client refuses every request
  // with this code until the next heartbeat. The outbox keeps a send made under it
  // and delivers it on the next readiness edge, so it is "not yet" rather than
  // "failed" — and it used to reach the reader as the bare code, which names
  // nothing they can act on (reported 2026-12-09, after a photo was added to a
  // waiting message over a phone link).
  if (code === "communication_frozen") return { key: "chat.sendOffline" };
  // The client was closed under the send (a generation swap, the app handing the
  // connection over): nothing was delivered, and it is not the text's fault.
  if (code === "client_closed") return { key: "chat.sendOffline" };
  if (classifyNatsError(error)) return { key: "chat.sendOffline" };
  // A file that never got there, before the one sentence that covers everything
  // else: the reader can act on a file, not on a send that "failed".
  const attachment = attachmentFailureText(code);
  if (attachment) return attachment;
  // Everything this build can name is above. What is left is a refusal only the
  // desktop (or the Agent behind it) knows the reason for — and "message failed
  // to send" reads as a verdict on the words, which is the one thing that was
  // fine. So the unknown remainder carries the desktop's own words: the reader
  // learns it was not their text, and a report of a failure no build can name
  // arrives with what is needed to name it (the desktop that answered is another
  // machine, and its log is not reachable from the phone).
  const detail = code.replace(/\s+/g, " ").trim();
  if (detail)
    return {
      key: "chat.sendFailedWith",
      params: {
        detail: detail.length > SEND_FAILURE_DETAIL_LIMIT
          ? `${detail.slice(0, SEND_FAILURE_DETAIL_LIMIT).trimEnd()}…`
          : detail,
      },
    };
  return { key: "chat.sendFailed" };
}

/**
 * How much of the desktop's own words a send failure shows.
 *
 * One line, not a stack trace: a toast has room for a sentence, and the point is
 * to name the cause rather than to be complete. The whole text is still in the
 * app's console log when a report needs more.
 */
export const SEND_FAILURE_DETAIL_LIMIT = 140;

export interface SendMessageOptions {
  remote: Remote;
  t: TFunction;
  message: string;
  attachments: MobileAttachment[];
  setMessage: Dispatch<SetStateAction<string>>;
  setAttachments: Dispatch<SetStateAction<MobileAttachment[]>>;
  setTransferProgress: (value: number | null) => void;
  sessionRefs?: SessionReferenceMap;
  compactionPending?: boolean;
  /**
   * Whether this conversation reads as still answering.
   *
   * The composer's own reading of the run (the timeline half of the context): a
   * send made under it is handed to the session with a queueing policy instead
   * of being refused.
   */
  streaming: boolean;
}

function deliveryCommandIdOf(error: unknown): string | null {
  const value = (error as { commandId?: unknown } | null | undefined)?.commandId;
  return typeof value === "string" && value.length > 0 ? value : null;
}

export function useSendMessage(options: SendMessageOptions): SendMessageApi {
  const inputRef = useCommittedRef(options);
  const { captureOperation, scope } = useConversationOperation(options.remote);
  const scopeRef = useCommittedRef(scope);
  const [receipt, setReceipt] = useState<{ scope: object; state: SendDeliveryState } | null>(null);
  const delivery = receipt?.scope === scope ? receipt.state : IDLE_DELIVERY;
  const setDelivery = useCallback((state: SendDeliveryState) => {
    setReceipt({ scope: scopeRef.current, state });
  }, [scopeRef]);
  const unknownRef = useRef<UnknownDelivery | null>(null);
  // ChatScreen survives navigation by session reference. Keep the durable
  // outbox intact, but never retry its old text or files in the next composer.
  useLayoutEffect(() => {
    unknownRef.current = null;
  }, [scope]);
  const send = useCallback(async (
    override?: string,
    intent?: SendMessageIntent,
  ): Promise<boolean> => {
    const { remote, t, message, attachments, setMessage, setAttachments, setTransferProgress,
      sessionRefs = {}, streaming } = inputRef.current;
    const draftValue = (override ?? message).trim();
    const value = expandSessionReferences(draftValue, sessionRefs);
    if (!value && !attachments.length) return false;
    const isCurrent = captureOperation();
    // TEMPORARY probe: the gate is checked here because this is the only place
    // that both presses and knows the link's state.
    probeStart({ phase: remote.phase, error: remote.error, desktopOnline: remote.desktopOnline });
    const sameText = () => [message.trim(), draftValue].includes(inputRef.current.message.trim());
    // A message written while a reply streams is not refused here: it is handed
    // to the session with a policy that says what it means, and the session holds
    // it until the turn boundary. `streaming` is this phone's reading of the
    // conversation, which can lag the desktop — a stale `true` is harmless (an
    // idle session simply runs the prompt), and a stale `false` leaves the legacy
    // refusal, which the reader is told about instead of being queued behind a
    // run they cannot see. A caller whose send *is* queueing names the policy
    // itself (`intent`), so that answer stops depending on the projection.
    const busyPolicy = intent?.busyPolicy ?? (streaming ? QUEUED_SEND_POLICY : undefined);
    const prior = unknownRef.current?.text === value && samePromptAttachments(unknownRef.current.attachments, attachments)
      ? unknownRef.current : null;
    const commandId = intent?.commandId ?? prior?.commandId;
    const sendOptions = busyPolicy || commandId
      ? {
          ...(busyPolicy ? { busyPolicy } : {}),
          ...(commandId ? { commandId } : {}),
        }
      : undefined;
    setDelivery({ status: "sending", commandId });
    setTransferProgress(attachments.length ? 0 : null);
    try {
      await remote.sendMessage(value, attachments, (done, total) => {
        if (isCurrent()) setTransferProgress(total > 0 ? done / total : null);
      }, sendOptions);
      probeMark("ack");
      if (!isCurrent()) return false;
      unknownRef.current = null;
      setDelivery({ status: "delivered" });
      if (sameText()) setMessage("");
      probeMark("draft-cleared");
      const submitted = new Set(attachments.map(item => item.localUri));
      setAttachments(inputRef.current.attachments.filter(item => !submitted.has(item.localUri)));
      return true;
    } catch (error) {
      if (!isCurrent()) return false;
      if (sameText()) setMessage(draftValue);
      const recordedId = deliveryCommandIdOf(error);
      if (recordedId) {
        // The outbox kept the request under this id: it may still deliver on
        // the next readiness edge, so this is unknown — not a refusable failure
        // and never a second request id.
        unknownRef.current = {
          attachments,
          busyPolicy,
          commandId: recordedId,
          draftValue,
          text: value,
        };
        setDelivery({ status: "unknown", commandId: recordedId });
        return false;
      }
      unknownRef.current = null;
      setDelivery({ status: "refused" });
      const failure = sendFailureText(error, readableDeviceName(remote.presence?.holder?.name));
      probeNoteLinkIssue(failure.key);
      showToast(t(failure.key, failure.params));
      return false;
    } finally {
      if (isCurrent()) setTransferProgress(null);
    }
  }, [captureOperation, inputRef, setDelivery]);

  const checkDelivery = useCallback(async (): Promise<boolean> => {
    const pending = unknownRef.current;
    if (!pending)
      return false;
    const { remote, t, setMessage, setAttachments, setTransferProgress } = inputRef.current;
    const isCurrent = captureOperation();
    setDelivery({ status: "sending", commandId: pending.commandId });
    setTransferProgress(pending.attachments.length ? 0 : null);
    try {
      const options = {
        ...(pending.busyPolicy ? { busyPolicy: pending.busyPolicy } : {}),
        commandId: pending.commandId,
      };
      await remote.sendMessage(pending.text, pending.attachments, (done, total) => {
        if (isCurrent()) setTransferProgress(total > 0 ? done / total : null);
      }, options);
      if (!isCurrent()) return false;
      unknownRef.current = null;
      setDelivery({ status: "delivered" });
      if ([pending.draftValue, pending.text].includes(inputRef.current.message.trim()))
        setMessage("");
      const submitted = new Set(pending.attachments.map(item => item.localUri));
      setAttachments(inputRef.current.attachments.filter(item => !submitted.has(item.localUri)));
      return true;
    } catch (error) {
      if (!isCurrent()) return false;
      const recordedId = deliveryCommandIdOf(error);
      if (recordedId) {
        unknownRef.current = { ...pending, commandId: recordedId };
        setDelivery({ status: "unknown", commandId: recordedId });
        return false;
      }
      unknownRef.current = null;
      setDelivery({ status: "refused" });
      const failure = sendFailureText(error, readableDeviceName(remote.presence?.holder?.name));
      probeNoteLinkIssue(failure.key);
      showToast(t(failure.key, failure.params));
      return false;
    } finally {
      if (isCurrent()) setTransferProgress(null);
    }
  }, [captureOperation, inputRef, setDelivery]);

  const retryMessage = useCallback(
    (item: TimelineItem) => {
      const { remote, t } = inputRef.current;
      const isCurrent = captureOperation();
      if (item.kind !== "message" || item.role !== "assistant") return;
      const items = remote.timeline.items;
      const index = items.findIndex(entry => entry.id === item.id);
      for (let i = index - 1; i >= 0; i -= 1) {
        const prev = items[i];
        if (prev?.kind === "message" && prev.role === "user") {
          void (async () => {
            const retryAttachments: MobileAttachment[] = [];
            for (const attachment of prev.attachments ?? []) {
              if (!isCurrent()) return;
              if (/^[a-z][a-z0-9+.-]*:\/\//i.test(attachment.path)) {
                const file = new File(attachment.path);
                retryAttachments.push({
                  localUri: file.uri,
                  name: attachment.name,
                  mimeType: mimeFor(attachment.name),
                  kind: attachment.kind === "image" ? "image" : "file",
                  originalSize: file.size,
                  transferSize: file.size,
                  mobilePreviewUnsupported: attachment.mobilePreviewUnsupported,
                });
                continue;
              }
              const info = await remote.prepareAttachment(attachment);
              const cached = remote.cachedAttachment(attachment);
              const file = cached?.file ?? (await remote.downloadAttachment(info));
              retryAttachments.push({
                localUri: file.uri,
                name: attachment.name,
                transferName: info.name,
                mimeType: info.mimeType,
                kind: attachment.kind === "image" ? "image" : "file",
                originalSize: info.size,
                transferSize: info.size,
                mobilePreviewUnsupported: attachment.mobilePreviewUnsupported,
              });
            }
            if (isCurrent()) {
              // A retry while the reply streams is the same decision a send is:
              // the session holds it rather than refusing it.
              await remote.sendMessage(prev.text, retryAttachments, undefined,
                inputRef.current.streaming ? { busyPolicy: QUEUED_SEND_POLICY } : undefined);
            }
          })().catch((error: unknown) => {
            if (!isCurrent()) return;
            const failure = sendFailureText(error, undefined);
            showToast(t(failure.key, failure.params));
          });
          return;
        }
      }
    },
    [captureOperation, inputRef],
  );

  const continueMessage = useCallback(
    (item: TimelineItem) => {
      const { remote, t, compactionPending } = inputRef.current;
      const compacting = compactionPending || remote.compacting;
      const isCurrent = captureOperation();
      if (compacting) { showToast(t("chat.compacting")); return; }
      if (item.kind !== "message" || item.role !== "assistant" || !item.runId) return;
      void remote
        .continueRun(remote.selectedSessionId, item.runId)
        .catch((error: unknown) => {
          if (!isCurrent()) return;
          const failure = sendFailureText(error, readableDeviceName(remote.presence?.holder?.name));
          showToast(t(failure.key, failure.params));
        });
    },
    [captureOperation, inputRef],
  );

  /**
   * Fork the conversation through the settled turn that produced this reply,
   * exactly like the desktop's Fork button: the fork point is the preceding
   * *user* entry's persisted identity, never the rendered text. A bubble whose
   * prompt was never persisted says so instead of forking the wrong turn.
   */
  const forkMessage = useCallback(
    (item: TimelineItem) => {
      const { remote, t } = inputRef.current;
      const isCurrent = captureOperation();
      if (item.kind !== "message" || item.role !== "assistant") return;
      const items = remote.timeline.items;
      const index = items.findIndex(entry => entry.id === item.id);
      for (let i = index - 1; i >= 0; i -= 1) {
        const prev = items[i];
        if (prev?.kind === "message" && prev.role === "user") {
          const sourceEntryId = prev.sourceEntryId?.trim();
          if (!sourceEntryId) {
            showToast(t("chat.forkFailed", { message: t("chat.forkNotPersisted") }));
            return;
          }
          void remote.forkConversation(sourceEntryId).catch((error: unknown) => {
            if (!isCurrent()) return;
            const message = error instanceof Error && error.message
              ? error.message
              : t("chat.forkUnknownError");
            showToast(t("chat.forkFailed", { message }));
          });
          return;
        }
      }
    },
    [captureOperation, inputRef],
  );

  return useMemo(() => ({ send, delivery, checkDelivery, retryMessage, continueMessage, forkMessage }),
    [send, delivery, checkDelivery, retryMessage, continueMessage, forkMessage]);
}
