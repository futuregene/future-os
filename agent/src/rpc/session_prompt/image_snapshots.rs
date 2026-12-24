//! Keep media bytes out of scheduler JSON and its idempotency key. Receipts
//! and turns use ordinary content blocks owned by the session content store.
use super::{build_frozen_user_message, PromptText, ServerSession};
use crate::llm::agy::protocol::PdfSnapshot;
use crate::types::{AgentMessage, Attachment, ContentBlock, ImageContent, InputModalities};
use anyhow::{ensure, Context, Result};
use std::{io::Read, path::Path};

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
    pub(super) pdfs: Vec<PdfSnapshot>,
}

pub(super) fn pdf_command(message: &str) -> bool {
    message
        .strip_prefix("/agy-pdf")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

fn pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

// Only called on the structured attachments of this exact submission. Never
// parse a name, manifest, model_context, or earlier message for file paths.
fn freeze_pdfs(attachments: &[Attachment]) -> Result<Vec<PdfSnapshot>> {
    let mut files = Vec::new();
    let mut remaining = PdfSnapshot::PROMPT_LIMIT;
    for attachment in attachments {
        let path = Path::new(&attachment.path);
        if !pdf_path(path) {
            continue;
        }
        ensure!(
            matches!(attachment.kind.as_str(), "file" | "") && path.is_absolute(),
            "/agy-pdf requires an absolute .pdf file attachment"
        );
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::{
                os::windows::fs::OpenOptionsExt,
                path::{Component, Prefix},
            };
            ensure!(
                matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))),
                "agy PDF requires a local drive path"
            );
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        ensure!(
            path.symlink_metadata()?.is_file(),
            "agy PDF must be a regular file"
        );
        let file = options
            .open(path)
            .context("cannot open agy PDF attachment")?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= PdfSnapshot::FILE_LIMIT as u64,
            "agy PDF must be a regular file of at most 20 MiB"
        );
        let size = meta.len() as usize;
        remaining = remaining
            .checked_sub(size)
            .context("agy PDF attachments exceed 30 MiB")?;
        let permit = MEDIA_BUDGET
            .try_acquire_many(size as u32)
            .context("Agent media queue is full; wait for earlier messages")?;
        let mut bytes = Vec::with_capacity(size + 1);
        file.take(size as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() == size && bytes.starts_with(b"%PDF-"),
            "invalid or changed agy PDF attachment"
        );
        files.push(PdfSnapshot {
            bytes,
            _permit: permit,
        });
    }
    ensure!(
        !files.is_empty(),
        "/agy-pdf requires an attached .pdf file, not a path in the message"
    );
    Ok(files)
}

impl ServerSession {
    pub(super) fn freeze_media(
        &self,
        attachments: &[Attachment],
        model: &str,
        prompt: PromptText<'_>,
    ) -> Result<FrozenMedia> {
        let mut media = FrozenMedia::default();
        let agy = model.starts_with("agy-cli/");
        let opted_in = agy && pdf_command(prompt.message);
        if attachments.is_empty() && !opted_in {
            return Ok(media);
        }
        let supports = self
            .model_registry
            .read()
            .request_model_input_modalities(model);
        // For AGY an allowed 30 MiB prompt can take 40 MiB plus URL headers.
        // Retain the independent shared queue and per-image preparation caps.
        if opted_in {
            ensure!(
                supports.image
                    && !prompt.automatic_persistent
                    && prompt.choice.is_none()
                    && self.created_by != "fusion",
                "/agy-pdf requires a direct prompt to a multimodal AGY model"
            );
            media.pdfs = freeze_pdfs(attachments)?;
        }
        let mut image_bytes = 0;
        let mut av_bytes = 0;
        for snapshot in self.scheduled_snapshots.values() {
            image_bytes += snapshot.frozen_media.image_bytes;
            av_bytes += snapshot.frozen_media.av_bytes;
        }
        for attachment in attachments {
            let path = &attachment.path;
            let kind = crate::utils::attachment_media_kind(&attachment.kind, path);
            ensure!(
                !agy || !pdf_path(Path::new(path)) || matches!(kind, "file" | ""),
                "attach PDFs as files, not as other media"
            );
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
        self.pdfs.extend(other.pdfs);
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
        let mut message = build_frozen_user_message(
            prompt.message,
            prompt.model_context,
            images,
            attachments,
            supports,
            |index| self.slots[index].as_ref().map(|(block, _)| block.clone()),
            |att| !self.pdfs.is_empty() && pdf_path(Path::new(&att.path)),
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
fn pdf_requires_an_exact_leading_command_and_an_explicit_file_path() {
    for text in ["/agy-pdf", "/agy-pdf 请总结", "/agy-pdf\ncompare"] {
        assert!(pdf_command(text));
    }
    for text in [
        " /agy-pdf",
        "try /agy-pdf",
        "/agy-pdfx",
        "/agy-pdf:/tmp/x.pdf",
        "read /tmp/x.pdf",
    ] {
        assert!(!pdf_command(text));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Report.PDF");
    std::fs::write(&path, b"%PDF-1.7\noriginal").unwrap();
    let att = Attachment {
        path: path.to_string_lossy().into_owned(),
        kind: "file".into(),
        ..Default::default()
    };
    let unrelated = Attachment {
        path: dir
            .path()
            .join("missing.txt")
            .to_string_lossy()
            .into_owned(),
        name: att.path.clone(),
        ..Default::default()
    };
    assert!(freeze_pdfs(std::slice::from_ref(&unrelated)).is_err());
    let files = freeze_pdfs(&[unrelated, att.clone()]).unwrap();
    std::fs::write(&path, b"not a PDF").unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].bytes, b"%PDF-1.7\noriginal");
    let media = FrozenMedia {
        slots: vec![None],
        pdfs: files,
        ..Default::default()
    };
    let message = media.message(
        PromptText::user_only("/agy-pdf compare"),
        &[],
        std::slice::from_ref(&att),
        FrozenMedia::RECEIPT_INPUTS,
    );
    assert_eq!(message.text(), "/agy-pdf compare");
    assert!(!serde_json::to_string(&message).unwrap().contains("%PDF-"));
    assert_eq!(
        message.metadata.unwrap()["attachments"][0]["path"],
        att.path
    );
    assert!(freeze_pdfs(std::slice::from_ref(&att)).is_err());
    std::fs::File::create(&path)
        .unwrap()
        .set_len(PdfSnapshot::FILE_LIMIT as u64 + 1)
        .unwrap();
    assert!(freeze_pdfs(std::slice::from_ref(&att))
        .err()
        .unwrap()
        .to_string()
        .contains("20 MiB"));
    #[cfg(unix)]
    {
        let link = dir.path().join("link.pdf");
        std::fs::write(&path, b"%PDF-1.7\ntarget").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(freeze_pdfs(&[Attachment {
            path: link.to_string_lossy().into_owned(),
            ..att
        }])
        .is_err());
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
