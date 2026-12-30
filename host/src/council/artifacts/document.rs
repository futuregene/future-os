//! Only a compact publication receipt at the end of a committed answer may
//! point at static review bytes. No wire path, URL, PDF or Office code is ever
//! opened by the host. A receipt maps to exactly one digest-derived filename.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::{fs::OpenOptions, io::Read, path::Path};

const LIMIT: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    name: String,
    format: String,
    source_digest: String,
    digest: String,
    pages: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bundle {
    name: String,
    format: String,
    source_digest: String,
    pages: Vec<Page>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    image: String,
    text: String,
}

pub(in crate::council) fn document_text(content: &str, page: usize) -> Option<String> {
    let doc: Bundle = serde_json::from_str(content).ok()?;
    doc.pages
        .into_iter()
        .nth(page.checked_sub(1)?)
        .map(|p| p.text)
}

fn read(root: &Path, hash: &str) -> Option<String> {
    if !is_digest(hash) || !root.is_absolute() || root.is_symlink() || !root.is_dir() {
        return None;
    }
    let path = root
        .canonicalize()
        .ok()?
        .join(format!(".futureos-review-{hash}.json"));
    let info = path.symlink_metadata().ok()?;
    if !info.is_file() || info.len() > LIMIT as u64 {
        return None;
    }
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = open.open(path).ok()?;
    let current = file.metadata().ok()?;
    if !current.is_file() || current.len() != info.len() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if current.nlink() != 1 || current.ino() != info.ino() || current.dev() != info.dev() {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is borrowed from the still-open file and the
        // initialized output struct is uniquely borrowed for this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.nNumberOfLinks != 1
        {
            return None;
        }
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != current.len() || format!("{:x}", Sha256::digest(&bytes)) != hash {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn receipt(text: &str) -> Option<Receipt> {
    let mut lines = text.trim_end().lines().rev();
    if lines.next()?.trim() != "```" {
        return None;
    }
    let raw = lines.next()?;
    if raw.len() > 1024 || lines.next()?.trim() != "```futureos-document" {
        return None;
    }
    let v: Receipt = serde_json::from_str(raw).ok()?;
    (is_digest(&v.digest)
        && is_digest(&v.source_digest)
        && (1..=100).contains(&v.pages)
        && matches!(v.format.as_str(), "pdf" | "ppt" | "pptx")
        && !v.name.starts_with('.')
        && v.name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_. ()（）".contains(c))
        && v.name
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", v.format))
        && crate::council::gateway::history::clean_label(&v.name) == v.name)
        .then_some(v)
}

fn valid_pages(data: &str, r: &Receipt) -> Option<()> {
    let doc: Bundle = serde_json::from_str(data).ok()?;
    if doc.name != r.name
        || doc.format != r.format
        || doc.source_digest != r.source_digest
        || doc.pages.len() != r.pages
    {
        return None;
    }
    for p in doc.pages {
        if p.text.len() > 4000 || p.text.contains('\0') || p.image.len() > 1398104 {
            return None;
        }
        let bytes = STANDARD.decode(&p.image).ok()?;
        if bytes.len() > 1048576 {
            return None;
        }
        let (w, h) = raster::jpeg(&bytes)?;
        if w == 0 || h == 0 || w > 4096 || h > 4096 || w * h > 4194304 {
            return None;
        }
    }
    Some(())
}

pub(super) fn candidate(
    work: &Work,
    entry: &str,
    text: &str,
    cwd: Option<&str>,
    load: bool,
) -> Option<Artifact> {
    let r = receipt(text)?;
    let dir = Path::new(cwd?);
    if !work.can_write || !dir.is_absolute() {
        return None;
    }
    // Listing is metadata only. Preview, annotation and binding recheck the
    // complete bundle against the exact receipt; no mutable source fallback.
    let content = if load {
        let data = read(dir, &r.digest)?;
        valid_pages(&data, &r)?;
        data
    } else {
        String::new()
    };
    Some(Artifact::from_parts(
        work,
        "document",
        entry,
        r.name,
        content,
        r.digest,
        crate::council::editions::PAGES,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn only_immutable_review_bytes_match_the_exact_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let mut data = std::io::Cursor::new(vec![]);
        image::RgbImage::new(4, 3)
            .write_to(&mut data, image::ImageFormat::Jpeg)
            .unwrap();
        let source = "b".repeat(64);
        let image = STANDARD.encode(data.into_inner());
        let content = json!({"format":"pptx","name":"汇报.pptx","sourceDigest":source,
            "pages":[{"text":"One","image":image},{"text":"Two","image":image}]})
        .to_string();
        let hash = format!("{:x}", Sha256::digest(&content));
        let text = format!(
            "Slides ready.\n```futureos-document\n{}\n```",
            json!({"name":"汇报.pptx","format":"pptx","pages":2,"digest":hash,"sourceDigest":source})
        );
        let mut r = receipt(&text).unwrap();
        let path = dir.path().join(format!(".futureos-review-{hash}.json"));
        fs::write(&path, &content).unwrap();
        let body = read(dir.path(), &hash).unwrap();
        assert_eq!(valid_pages(&body, &r), Some(()));
        assert_eq!(document_text(&body, 2).as_deref(), Some("Two"));
        assert_eq!(document_text(&body, 3), None);
        r.pages = 1;
        assert!(valid_pages(&body, &r).is_none());
        assert!(receipt(&text.replace("汇报.pptx", "../bad.pptx")).is_none());
        assert!(receipt(&format!("{text}\nmore")).is_none());
        assert!(read(dir.path(), "../other").is_none());
        fs::write(&path, "changed").unwrap();
        assert!(read(dir.path(), &hash).is_none());
        #[cfg(unix)]
        {
            let other = dir.path().join("other");
            fs::write(&other, &content).unwrap();
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert!(read(dir.path(), &hash).is_none());
            fs::remove_file(&path).unwrap();
            fs::hard_link(&other, &path).unwrap();
            assert!(read(dir.path(), &hash).is_none());
        }
    }
}
