//! The `view_image` tool: attach a local image file to the model's next request.
//!
//! Only offered to models advertising image input. The encoded image is held
//! out of the persisted transcript (like Computer Use screenshots) and attached
//! as an ephemeral multimodal user message right after the tool result, so old
//! images never accumulate in the session context. The tool result carries the
//! path, letting the model call `view_image` again when it needs a re-look.

use super::{current_tool_call_id, make_tool, workspace_path};
use crate::types::AgentTool;
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub const TOOL_NAME: &str = "view_image";

tokio::task_local! {
    static IMAGE_SLOT: Arc<ImageSlot>;
}

pub fn is_tool_name(name: &str) -> bool {
    name == TOOL_NAME
}

/// One encoded image, keyed by the tool call that produced it.
#[derive(Debug, Clone)]
pub struct ViewedImage {
    pub call_id: String,
    pub path: String,
    pub data_url: String,
    pub caption: String,
}

/// Per-run slot holding images produced by the latest tool batch. Entries are
/// consumed by the next model request and never persisted.
#[derive(Default)]
pub struct ImageSlot {
    images: Mutex<HashMap<String, ViewedImage>>,
}

impl ImageSlot {
    pub fn store(&self, image: ViewedImage) {
        self.images.lock().insert(image.call_id.clone(), image);
    }

    /// Images for these tool call ids, in call order.
    pub fn matching(&self, call_ids: &[String]) -> Vec<ViewedImage> {
        let images = self.images.lock();
        call_ids
            .iter()
            .filter_map(|id| images.get(id).cloned())
            .collect()
    }

    pub fn clear(&self) {
        self.images.lock().clear();
    }
}

/// Run a view_image invocation with the current run's image slot.
pub async fn with_image_slot<F: Future>(slot: Arc<ImageSlot>, future: F) -> F::Output {
    IMAGE_SLOT.scope(slot, future).await
}

fn view_image_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Image file path"
            },
            "crop": {
                "type": "object",
                "description": "Pixel rectangle in source image coordinates",
                "properties": {
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                    "width": {"type": "integer"},
                    "height": {"type": "integer"}
                },
                "required": ["x", "y", "width", "height"]
            }
        },
        "required": ["path"]
    })
}

fn view_image_handler(args: Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        #[derive(serde::Deserialize)]
        struct Crop {
            x: u32,
            y: u32,
            width: u32,
            height: u32,
        }
        #[derive(serde::Deserialize)]
        struct Params {
            path: String,
            #[serde(default)]
            crop: Option<Crop>,
        }
        let params: Params = serde_json::from_value(args)?;
        let path = workspace_path(&params.path)?;
        let metadata = tokio::fs::metadata(&path)
            .await
            .map_err(|error| anyhow!("Cannot view image {}: {error}", path.display()))?;
        if !metadata.is_file() {
            return Err(anyhow!("Cannot view image {}: not a file", path.display()));
        }
        let path_text = path.to_string_lossy().to_string();
        let (data_url, caption) = if let Some(crop) = params.crop {
            let image = tokio::task::spawn_blocking({
                let path = path.clone();
                let crop = (crop.x, crop.y, crop.width, crop.height);
                move || {
                    crate::utils::image_data_url_for_model_crop_sized(
                        &path.to_string_lossy(),
                        crop.0,
                        crop.1,
                        crop.2,
                        crop.3,
                    )
                }
            })
            .await
            .map_err(|error| anyhow!("Image crop task failed: {error}"))?
            .ok_or_else(|| {
                anyhow!(
                    "Cannot view image {path_text}: unsupported image, invalid crop, or too large"
                )
            })?;
            let (width, height) = image.crop.unwrap_or((image.width, image.height));
            let caption = format!(
                "{path_text} (crop x={}, y={}, width={}, height={} of {}x{})",
                crop.x, crop.y, width, height, image.width, image.height
            );
            (image.data_url, caption)
        } else {
            let image = tokio::task::spawn_blocking({
                let path_text = path_text.clone();
                move || crate::utils::image_data_url_for_model_sized(&path_text)
            })
            .await
            .map_err(|error| anyhow!("Image read task failed: {error}"))?
            .ok_or_else(|| {
                anyhow!(
                    "Cannot view image {path_text}: unsupported image, unreadable, or exceeds size limit"
                )
            })?;
            let caption = format!("{path_text} ({}x{})", image.width, image.height);
            (image.data_url, caption)
        };

        let call_id = current_tool_call_id();
        let _ = IMAGE_SLOT.try_with(|slot| {
            slot.store(ViewedImage {
                call_id,
                path: path_text.clone(),
                data_url,
                caption: caption.clone(),
            });
        });
        Ok(format!(
            "Viewed {caption}. Attached to your next turn; call view_image again to re-view it later."
        ))
    })
}

pub fn view_image_tool() -> AgentTool {
    make_tool(
        TOOL_NAME,
        "View an image in your context. Optional pixel crop {x,y,width,height} enlarges a region.",
        view_image_schema(),
        view_image_handler,
        vec![],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::with_workspace_scope;
    use base64::Engine as _;

    fn png_fixture(
        name: &str,
        width: u32,
        height: u32,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = crate::test_support::unique_temp_path(&format!("view-image-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        })
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
        (dir, path)
    }

    async fn run_tool(
        workspace: &std::path::Path,
        args: Value,
        slot: Arc<ImageSlot>,
    ) -> (Result<String>, Arc<ImageSlot>) {
        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async {
                crate::tools::with_tool_call_id(
                    "call-1".to_string(),
                    with_image_slot(slot.clone(), async move {
                        let tool = view_image_tool();
                        (tool.handler)(args).await
                    }),
                )
                .await
            },
        )
        .await;
        (result, slot)
    }

    #[test]
    fn definition_is_compact_and_named() {
        let tool = view_image_tool();
        assert_eq!(tool.def.function.name, "view_image");
        assert!(tool.def.function.description.len() < 120);
        assert_eq!(tool.def.function.parameters["required"][0], "path");
        assert!(tool.def.function.parameters["properties"]["crop"].is_object());
    }

    #[tokio::test]
    async fn attaches_image_to_slot_and_reports_path() {
        let (dir, path) = png_fixture("attach", 24, 16);
        let slot = Arc::new(ImageSlot::default());
        let (result, slot) = run_tool(&dir, json!({"path": path.to_string_lossy()}), slot).await;
        let text = result.unwrap();
        assert!(text.contains(path.to_string_lossy().as_ref()), "{text}");
        assert!(text.contains("24x16"), "{text}");
        let viewed = slot.matching(&["call-1".to_string()]);
        assert_eq!(viewed.len(), 1);
        assert_eq!(viewed[0].path, path.to_string_lossy());
        let encoded = viewed[0].data_url.split_once(',').unwrap().1;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(&bytes[..4], b"\x89PNG");
        // Only the requested call id matches.
        assert!(slot.matching(&["call-2".to_string()]).is_empty());
        slot.clear();
        assert!(slot.matching(&["call-1".to_string()]).is_empty());
    }

    #[tokio::test]
    async fn crop_attaches_only_the_requested_region() {
        let (dir, path) = png_fixture("crop", 40, 30);
        let slot = Arc::new(ImageSlot::default());
        let (result, slot) = run_tool(
            &dir,
            json!({
                "path": path.to_string_lossy(),
                "crop": {"x": 4, "y": 6, "width": 10, "height": 8}
            }),
            slot,
        )
        .await;
        let text = result.unwrap();
        assert!(
            text.contains("crop x=4, y=6, width=10, height=8 of 40x30"),
            "{text}"
        );
        let viewed = slot.matching(&["call-1".to_string()]);
        assert_eq!(viewed.len(), 1);
        assert!(viewed[0].caption.contains("width=10, height=8"));
        let encoded = viewed[0].data_url.split_once(',').unwrap().1;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (10, 8));
    }

    #[tokio::test]
    async fn clamped_crop_reports_the_actual_region() {
        let (dir, path) = png_fixture("clamped-crop", 40, 30);
        let slot = Arc::new(ImageSlot::default());
        let (result, slot) = run_tool(
            &dir,
            json!({
                "path": path.to_string_lossy(),
                "crop": {"x": 35, "y": 25, "width": 20, "height": 20}
            }),
            slot,
        )
        .await;
        let text = result.unwrap();
        assert!(
            text.contains("crop x=35, y=25, width=5, height=5 of 40x30"),
            "{text}"
        );
        let viewed = slot.matching(&["call-1".to_string()]);
        assert_eq!(viewed.len(), 1);
        assert!(viewed[0].caption.contains("width=5, height=5 of 40x30"));
    }

    #[tokio::test]
    async fn missing_and_non_image_files_are_named_errors() {
        let (dir, _) = png_fixture("missing", 8, 8);
        let slot = Arc::new(ImageSlot::default());
        let (missing, _) = run_tool(&dir, json!({"path": "missing.png"}), slot.clone()).await;
        let error = missing.unwrap_err().to_string();
        assert!(error.contains("missing.png"), "{error}");

        std::fs::write(dir.join("notes.txt"), "not an image").unwrap();
        let (not_image, _) = run_tool(&dir, json!({"path": "notes.txt"}), slot).await;
        let error = not_image.unwrap_err().to_string();
        assert!(error.contains("notes.txt"), "{error}");
    }
}
