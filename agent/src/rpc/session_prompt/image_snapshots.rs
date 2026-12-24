//! Keep media bytes out of scheduler JSON and its idempotency key. Receipts
//! and turns use ordinary content blocks owned by the session content store.
use super::{build_user_message_with_model_context, PromptText, ServerSession};
use crate::types::{AgentMessage, Attachment, ContentBlock, ImageContent, InputModalities};
use anyhow::{ensure, Context, Result};

const QUEUED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
// Allow a full 32 MiB video after base64 expansion without raising image limits.
const QUEUED_AV_BYTES: usize = 48 * 1024 * 1024;
static MEDIA_BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(128 * 1024 * 1024);

#[derive(Default)]
pub(super) struct FrozenMedia {
    // One slot per attachment, including ordinary files and path-only media.
    // Edits and coalesced prompts can name the same path at different times.
    slots: Vec<Option<(ContentBlock, tokio::sync::SemaphorePermit<'static>)>>,
    image_bytes: usize,
    av_bytes: usize,
    has_av: bool,
}

impl ServerSession {
    pub(super) fn freeze_media(
        &self,
        attachments: &[Attachment],
        model: &str,
    ) -> Result<FrozenMedia> {
        let mut media = FrozenMedia::default();
        if attachments.is_empty() {
            return Ok(media);
        }
        let supports = self
            .model_registry
            .read()
            .request_model_input_modalities(model);
        // For AGY an allowed 30 MiB prompt can take 40 MiB plus URL headers.
        // Retain the independent shared queue and per-image preparation caps.
        let agy = model.starts_with("agy-cli/");
        let mut image_bytes = 0;
        let mut av_bytes = 0;
        for snapshot in self.scheduled_snapshots.values() {
            image_bytes += snapshot.frozen_media.image_bytes;
            av_bytes += snapshot.frozen_media.av_bytes;
        }
        for attachment in attachments {
            let path = &attachment.path;
            let kind = crate::utils::attachment_media_kind(&attachment.kind, path);
            media.has_av |= matches!(kind, "audio" | "video");
            let unavailable =
                || format!("Cannot snapshot {kind} {path}: unsupported, unreadable or too large");
            let slot = match kind {
                "image" => {
                    let url = crate::utils::attachment_image_url(path, supports.original_image)
                        .with_context(unavailable)?;
                    media.image_bytes += url.len();
                    if agy {
                        ensure!(image_bytes + media.image_bytes <= QUEUED_AV_BYTES, "Queued images exceed 48 MiB; wait for earlier messages or send fewer images");
                    } else {
                        ensure!(image_bytes + media.image_bytes <= QUEUED_IMAGE_BYTES,
                            "Queued images exceed 32 MiB; wait for earlier messages or send fewer images");
                    }
                    let permit = MEDIA_BUDGET
                        .try_acquire_many(url.len() as u32)
                        .context("Agent media queue is full; wait for earlier messages")?;
                    Some((ContentBlock::image(url), permit))
                }
                "audio" if supports.audio => Some(media.freeze_av(kind, path, av_bytes)?),
                "video" if supports.video => Some(media.freeze_av(kind, path, av_bytes)?),
                _ => None,
            };
            media.slots.push(slot);
        }
        Ok(media)
    }
}

impl FrozenMedia {
    // Receipts need no live path in the model-visible manifest for AV that
    // was already captured. Path-only slots still fall back to the manifest.
    pub(super) const RECEIPT_INPUTS: InputModalities = InputModalities {
        original_image: false,
        image: false,
        audio: true,
        video: true,
    };

    fn freeze_av(
        &mut self,
        kind: &str,
        path: &str,
        queued: usize,
    ) -> Result<(ContentBlock, tokio::sync::SemaphorePermit<'static>)> {
        let unavailable =
            || format!("Cannot snapshot {kind} {path}: unsupported, unreadable or too large");
        let source = crate::utils::MediaSource::open(kind, path).with_context(unavailable)?;
        let bytes = source.encoded_len();
        ensure!(
            queued + self.av_bytes + bytes <= QUEUED_AV_BYTES,
            "Queued audio/video exceeds 48 MiB; wait for earlier messages or send fewer files"
        );
        let permit = MEDIA_BUDGET
            .try_acquire_many(bytes as u32)
            .context("Agent media queue is full; wait for earlier messages")?;
        let url = source.data_url().with_context(unavailable)?;
        self.av_bytes += bytes;
        let block = if kind == "audio" {
            ContentBlock::audio(url)
        } else {
            ContentBlock::video(url)
        };
        Ok((block, permit))
    }

    pub(super) fn append(&mut self, other: Self) {
        self.slots.extend(other.slots);
        self.image_bytes += other.image_bytes;
        self.av_bytes += other.av_bytes;
        self.has_av |= other.has_av;
    }

    pub(super) fn add_candidates(&self, candidates: &mut future_fusion::UserImages) {
        for (block, _) in self.slots.iter().flatten() {
            if let ContentBlock::Image { image_url } = block {
                candidates.add_candidate(|| image_url.url.as_deref());
            }
        }
    }

    pub(super) fn message(
        &self,
        prompt: PromptText<'_>,
        images: &[ImageContent],
        attachments: &[Attachment],
        supports: InputModalities,
    ) -> AgentMessage {
        let mut message = build_user_message_with_model_context(
            prompt.message,
            prompt.model_context,
            images,
            attachments,
            supports,
            |index| self.slots[index].as_ref().map(|(block, _)| block.clone()),
        );
        if self.image_bytes > 0 {
            message
                .metadata
                .get_or_insert_with(Default::default)
                .insert(AgentMessage::FROZEN_IMAGES_KEY.into(), true.into());
        }
        if self.has_av {
            message
                .metadata
                .get_or_insert_with(Default::default)
                .insert(AgentMessage::FROZEN_AV_KEY.into(), true.into());
        }
        message
    }
}

#[test]
fn queue_budget_counts_encoded_urls_across_edits_and_submissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sound.mp3");
    let path = path.to_str().unwrap();
    std::fs::write(path, b"sound").unwrap();
    let bytes = crate::utils::audio_data_url_for_model(path).unwrap().len();
    let mut media = FrozenMedia::default();
    let queued = QUEUED_AV_BYTES - bytes;
    let slot = media.freeze_av("audio", path, queued).unwrap();
    media.slots.push(Some(slot));
    assert_eq!(media.av_bytes, bytes);
    assert!(media.freeze_av("audio", path, queued).is_err());
}
