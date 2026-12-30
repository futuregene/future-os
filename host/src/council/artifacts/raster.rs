//! Exact static raster bytes, never a path, fetch, renderer, or thumbnail.
//! Keep the mobile decoder's smaller budget on every host. Reject metadata
//! containers rather than strip private information and attest different bytes.
use super::{Artifact, Work};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Cursor;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ENCODED: usize = MAX_BYTES.div_ceil(3) * 4;
pub(super) const MAX_FIELD: usize = MAX_ENCODED + 64;
const EDGE: u32 = 4096;

pub(super) struct Picture {
    pub(super) mime: &'static str,
    pub(super) digest: String,
    content: String,
    size: (u32, u32),
}

impl Picture {
    pub(super) fn artifact(self, work: &Work, entry: &str, number: usize) -> Artifact {
        let (w, h) = self.size;
        let format = if self.mime == "image/png" {
            "PNG"
        } else {
            "JPEG"
        };
        let title = format!("图 / Image {number} · {format} · {w}×{h}");
        Artifact::from_parts(
            work,
            "raster",
            entry,
            title,
            self.content,
            self.digest,
            self.mime,
        )
    }
}

pub(super) fn parse(
    kind: &str,
    header: &str,
    reference: Option<(String, String)>,
    decode: bool,
) -> Option<Picture> {
    let mut metadata: Value = serde_json::from_str(header).ok()?;
    let fields = metadata.as_object_mut()?;
    let (mime, content) = match kind {
        "image_url" if fields.len() == 1 => {
            let mut value = fields.remove("image_url")?;
            if let Some((encoding, body)) = reference {
                value = match encoding.as_str() {
                    "json" if value.as_object()?.is_empty() => serde_json::from_str(&body).ok()?,
                    "text" if value == "" => Value::String(body),
                    _ => return None,
                };
            }
            let data = match &value {
                Value::Object(map) if map.len() == 1 => map.get("url")?.as_str()?,
                Value::String(data) => data,
                _ => return None,
            };
            // The Agent's inline data envelope is the only allowed transport.
            // No URL parsing, percent decoding, additional parameters or I/O.
            let (prefix, payload) = data.split_once(',')?;
            let mime = match prefix {
                "data:image/png;base64" => "image/png",
                "data:image/jpeg;base64" => "image/jpeg",
                _ => return None,
            };
            (mime, payload.to_owned())
        }
        "image" if fields.len() == 2 => {
            let mime = match fields.get("mime_type")?.as_str()? {
                "image/png" => "image/png",
                "image/jpeg" => "image/jpeg",
                _ => return None,
            };
            let data = fields.get("data")?.as_str()?;
            let content = match reference {
                Some((encoding, body)) if encoding == "text" && data.is_empty() => body,
                Some(_) => return None,
                None => data.to_owned(),
            };
            (mime, content)
        }
        _ => return None,
    };
    if content.len() > MAX_ENCODED {
        return None;
    }
    let bytes = STANDARD.decode(&content).ok()?;
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let (format, size) = if mime == "image/png" {
        (ImageFormat::Png, png(&bytes)?)
    } else {
        (ImageFormat::Jpeg, jpeg(&bytes)?)
    };
    let (w, h) = size;
    if w == 0 || h == 0 || w > EDGE || h > EDGE || w * h > 4_194_304 {
        return None;
    }
    if decode {
        verify_pixels(&bytes, format, size)?;
    }
    Some(Picture {
        mime,
        content,
        digest: format!("{:x}", Sha256::digest(&bytes)),
        size,
    })
}

// Decoder limits are upper bounds, not proof that the decoded dimensions
// match the exact size advertised by the independent framing check.
fn verify_pixels(bytes: &[u8], format: ImageFormat, size: (u32, u32)) -> Option<()> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(size.0);
    limits.max_image_height = Some(size.1);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if (image.width(), image.height()) != size {
        return None;
    }
    Some(())
}

fn png(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut size = None;
    let mut data = false;
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        if len > rest.len() - 12 {
            return None;
        }
        let mut crc = flate2::Crc::new();
        crc.update(&rest[4..8 + len]);
        if crc.sum().to_be_bytes() != rest[8 + len..12 + len] {
            return None;
        }
        match &rest[4..8] {
            b"IHDR" if size.is_none() && len == 13 => {
                size = Some((
                    u32::from_be_bytes(rest[8..12].try_into().ok()?),
                    u32::from_be_bytes(rest[12..16].try_into().ok()?),
                ));
            }
            b"IDAT" if size.is_some() => data |= len > 0,
            b"IEND" if data && len == 0 && rest.len() == 12 => return size,
            b"PLTE" | b"tRNS" | b"sRGB" | b"gAMA" | b"cHRM" | b"sBIT" | b"bKGD" | b"pHYs"
                if size.is_some() && !data && len <= 768 => {}
            _ => return None, // includes APNG, EXIF, comments, compressed profiles
        }
        rest = &rest[12 + len..];
    }
    None
}

// Walk all markers, including the gaps between progressive scans. A decoder
// accepting a truncated stream or stopping at the first EOI is not a seal.
pub(super) fn jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(&[0xff, 0xd8])?;
    let mut size = None;
    let mut scans = 0;
    let mut in_scan = false;
    loop {
        if in_scan {
            let marker = rest.iter().position(|b| *b == 0xff)?;
            rest = &rest[marker..];
        }
        rest = rest.strip_prefix(&[0xff])?;
        while rest.first() == Some(&0xff) {
            rest = &rest[1..];
        }
        let (&marker, tail) = rest.split_first()?;
        rest = tail;
        match marker {
            0x00 | 0xd0..=0xd7 if in_scan => continue,
            0xd9 if scans > 0 && rest.is_empty() => return size,
            _ => (),
        }
        in_scan = false;
        let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
        let body = rest.get(2..len)?;
        match marker {
            0xc0 | 0xc2 if size.is_none() && body.len() >= 6 && body[0] == 8 => {
                if !matches!(body[5], 1 | 3) || body.len() != 6 + 3 * usize::from(body[5]) {
                    return None;
                }
                size = Some((
                    u16::from_be_bytes([body[3], body[4]]) as u32,
                    u16::from_be_bytes([body[1], body[2]]) as u32,
                ));
            }
            0xda if size.is_some() && scans < 64 && body.len() >= 6 => {
                scans += 1;
                in_scan = true;
            }
            0xdb | 0xc4 | 0xdd => (), // quantization, Huffman, restart interval
            0xe0 if body.starts_with(b"JFIF\0") && body.len() == 14 => (),
            0xee if body.starts_with(b"Adobe") && body.len() == 12 => (),
            _ => return None,
        }
        rest = &rest[len..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encoded(format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(7, 5, image::Rgb([25, 100, 225]))
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn decoded_size_must_match_both_axes_not_just_fit_the_budget() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg] {
            let bytes = encoded(format);
            assert_eq!(verify_pixels(&bytes, format, (7, 5)), Some(()));
            for claimed in [(8, 5), (7, 6), (6, 5), (7, 4)] {
                assert_eq!(
                    verify_pixels(&bytes, format, claimed),
                    None,
                    "{format:?} {claimed:?}"
                );
            }
        }
    }

    #[test]
    fn legacy_inline_and_referenced_strings_agree_but_ambiguous_sources_fail_closed() {
        let bytes = encoded(ImageFormat::Jpeg);
        let body = STANDARD.encode(&bytes);
        let envelope = format!("data:image/jpeg;base64,{body}");
        let inline = json!({"image_url":envelope}).to_string();
        let direct = parse("image_url", &inline, None, true).unwrap();
        let sealed = parse(
            "image_url",
            r#"{"image_url":""}"#,
            Some(("text".into(), envelope)),
            true,
        )
        .unwrap();
        assert_eq!(direct.mime, "image/jpeg");
        assert_eq!(direct.content, body);
        assert_eq!(direct.digest, format!("{:x}", Sha256::digest(&bytes)));
        assert_eq!(sealed.digest, direct.digest);
        assert_eq!(sealed.content, direct.content);
        let header = json!({"mime_type":"image/jpeg","data":body}).to_string();
        assert!(parse("image", &header, Some(("text".into(), body.clone())), true).is_none());
        assert!(parse(
            "image",
            r#"{"mime_type":"image/jpeg","data":""}"#,
            Some(("json".into(), body.clone())),
            true
        )
        .is_none());
        let extra = json!({"mime_type":"image/jpeg","data":body,"path":"../other"}).to_string();
        assert!(parse("image", &extra, None, true).is_none());
        assert!(parse("tool_result", &header, None, true).is_none());
    }

    #[test]
    fn png_accepts_physical_resolution_before_pixels_only_and_checks_chunk_extent() {
        let base = encoded(ImageFormat::Png);
        // A print proof may carry a pHYs chunk (pixels per metre).
        let mut chunk = b"\x00\x00\x00\x09pHYs\x00\x00\x2e\x23\x00\x00\x2e\x23\x01".to_vec();
        let mut crc = flate2::Crc::new();
        crc.update(&chunk[4..]);
        chunk.extend_from_slice(&crc.sum().to_be_bytes());
        let mut valid = [&base[..33], &chunk, &base[33..]].concat();
        assert_eq!(png(&valid), Some((7, 5)));
        assert_eq!(verify_pixels(&valid, ImageFormat::Png, (7, 5)), Some(()));
        let end = base.len() - 12;
        assert_eq!(png(&[&base[..end], &chunk, &base[end..]].concat()), None);
        valid[33..37].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(png(&valid), None);
    }

    #[test]
    fn jpeg_marker_padding_and_adobe_color_transform_do_not_mask_invalid_components() {
        let base = encoded(ImageFormat::Jpeg);
        let app14 = b"\xff\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x01";
        let mut bytes = [&base[..2], app14, &base[2..]].concat();
        assert_eq!(jpeg(&bytes), Some((7, 5)));
        let frame = bytes.windows(2).position(|s| s == [0xff, 0xc0]).unwrap();
        assert_eq!(bytes[frame + 9], 3);
        // Four components are unsupported; one is supported only if the frame
        // length agrees. Never trust the first two dimensions in isolation.
        for count in [4, 1] {
            bytes[frame + 9] = count;
            assert_eq!(jpeg(&bytes), None);
        }
    }
}
