//! Keep the scheduler's JSON (including its idempotency key and display paths)
//! free of image bytes. The accepted run owns the bounded, model-ready copies;
//! durable receipts and turns use ordinary image blocks, so the session content
//! store owns deduplication, fork references, reset and deletion.
use super::{build_user_message_with_model_context, PromptText, ServerSession};
use crate::types::{AgentMessage, Attachment, ContentBlock, ImageContent, InputModalities};
use anyhow::{ensure, Context, Result};

const QUEUED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
// The scheduler already budgets JSON payloads globally. These out-of-band
// bytes also need a process ceiling, returned on every drop/cancellation path.
static IMAGE_BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(128 * 1024 * 1024);

#[derive(Default)]
pub(super) struct FrozenImages(Vec<(String, tokio::sync::SemaphorePermit<'static>)>);

impl ServerSession {
    pub(super) fn freeze_images(
        &self,
        attachments: &[Attachment],
        model: &str,
    ) -> Result<FrozenImages> {
        let mut images = FrozenImages::default();
        if !attachments.iter().any(|a| a.kind == "image") {
            return Ok(images);
        }
        let original = self
            .model_registry
            .read()
            .request_model_input_modalities(model)
            .original_image;
        let mut bytes: usize = self
            .scheduled_snapshots
            .values()
            .flat_map(|s| &s.frozen_images.0)
            .map(|(url, _)| url.len())
            .sum();
        for attachment in attachments.iter().filter(|a| a.kind == "image") {
            let url = crate::utils::attachment_image_url(&attachment.path, original).with_context(
                || {
                    format!(
                        "Cannot snapshot image {}: unsupported, unreadable or too large",
                        attachment.path
                    )
                },
            )?;
            bytes += url.len();
            ensure!(
                bytes <= QUEUED_IMAGE_BYTES,
                "Queued images exceed 32 MiB; wait for earlier messages or send fewer images"
            );
            let permit = IMAGE_BUDGET
                .try_acquire_many(url.len() as u32)
                .context("Agent image queue is full; wait for earlier messages")?;
            images.0.push((url, permit));
        }
        Ok(images)
    }
}

impl FrozenImages {
    pub(super) fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub(super) fn add_candidates(&self, candidates: &mut future_fusion::UserImages) {
        for (url, _) in &self.0 {
            candidates.add_candidate(|| Some(url.as_str()));
        }
    }

    pub(super) fn message(
        &self,
        prompt: PromptText<'_>,
        images: &[ImageContent],
        attachments: &[Attachment],
        supports: InputModalities,
    ) -> AgentMessage {
        // Positional, never keyed by path: coalesced prompts or queue edits can
        // name the same file at several different moments.
        let urls = std::cell::RefCell::new(self.0.iter());
        let mut message = build_user_message_with_model_context(
            prompt.message,
            prompt.model_context,
            images,
            attachments,
            supports,
            &|_| urls.borrow_mut().next().map(|(url, _)| url.clone()),
        );
        if !self.0.is_empty() {
            // A text-only parent (or a receipt) still owns the image, as with
            // legacy inline input. Client strips unsupported media on dispatch.
            if !supports.image {
                message
                    .content
                    .extend(self.0.iter().map(|(url, _)| ContentBlock::image(url)));
            }
            message
                .metadata
                .get_or_insert_with(Default::default)
                .insert(AgentMessage::FROZEN_IMAGES_KEY.into(), true.into());
        }
        message
    }
}
