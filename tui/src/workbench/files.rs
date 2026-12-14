//! The 文件 panel's tree, and what each file can be previewed as.
//!
//! The panel shows the session workspace as a tree: one row per visible entry,
//! directories first, their children indented beneath them once expanded. It is
//! *flat*, not recursive — [`FileTree::rows`] is the exact list the panel paints,
//! which is what makes a click resolve to a row instead of a path that has to be
//! looked up again.
//!
//! Two rules keep it usable on a real repository:
//!
//! * **A directory is read when it is opened**, never before. Scanning a tree
//!   eagerly is what makes a file browser stall on `node_modules`.
//! * **A listing is bounded** ([`MAX_ENTRIES_PER_DIR`]). A directory with ten
//!   thousand files says so and lists the first slice; the panel must not become
//!   a spinner.
//!
//! Nothing here reads file *contents* except [`preview_kind`], which sniffs the
//! first bytes to tell an image from text — the extension alone lies both ways.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How many entries one directory contributes to the panel.
pub const MAX_ENTRIES_PER_DIR: usize = 400;

/// The largest file [`preview_kind`] will call text. A preview of a 200 MB log
/// is not a preview.
pub const MAX_TEXT_PREVIEW_BYTES: u64 = 512 * 1024;

/// One painted row of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNode {
    /// Absolute or workspace-relative path, exactly as the filesystem spelled it.
    pub path: PathBuf,
    /// The last path segment — what the row prints.
    pub name: String,
    /// Nesting depth: 0 for a child of the workspace root.
    pub depth: usize,
    pub kind: NodeKind,
    /// Directories only: is it open?
    pub expanded: bool,
    /// Its size in bytes, when one read told us (files only).
    pub size: u64,
    /// The directory held more entries than the panel lists.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Dir,
    File,
}

impl FileNode {
    pub fn is_dir(&self) -> bool {
        self.kind == NodeKind::Dir
    }
}

/// What a preview can show for a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// A picture the terminal can draw as a thumbnail.
    Image,
    /// Markdown, rendered.
    Markdown,
    /// Any other readable text, shown as lines.
    Text,
    /// Nothing to show: a binary, or a file past the preview cap.
    Opaque,
}

impl PreviewKind {
    pub fn shows_something(self) -> bool {
        !matches!(self, Self::Opaque)
    }
}

/// The panel's tree: the visible rows plus the directories that are open.
///
/// `rows` is the *painted* list and stays in sync with `expanded` by
/// construction — every mutation goes through [`FileTree::open`],
/// [`FileTree::close`] and [`FileTree::rescan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileTree {
    /// The workspace the tree describes.
    pub root: String,
    rows: Vec<FileNode>,
    expanded: BTreeSet<PathBuf>,
    /// The root directory held more entries than the panel lists.
    pub truncated: bool,
    /// Why the root could not be read, when it could not.
    pub error: Option<String>,
}

impl FileTree {
    /// Read `root`'s first level. Nothing else: children arrive as they open.
    pub fn scan(root: &str) -> Self {
        let mut tree = Self {
            root: root.to_string(),
            rows: Vec::new(),
            expanded: BTreeSet::new(),
            truncated: false,
            error: None,
        };
        if root.trim().is_empty() {
            return tree;
        }
        match read_dir(Path::new(root), 0) {
            Ok((nodes, truncated)) => {
                tree.rows = nodes;
                tree.truncated = truncated;
            }
            Err(error) => tree.error = Some(error),
        }
        tree
    }

    /// The rows the panel paints, in order.
    pub fn rows(&self) -> &[FileNode] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The row at `index`.
    pub fn get(&self, index: usize) -> Option<&FileNode> {
        self.rows.get(index)
    }

    /// A tree built from rows in hand, without touching the filesystem.
    ///
    /// The demo and the screenshot scenarios need a believable tree that does
    /// not depend on whose checkout is rendered; the panel cannot tell the
    /// difference, which is what makes it a usable fixture.
    pub fn from_rows(root: &str, rows: Vec<FileNode>) -> Self {
        let expanded = rows
            .iter()
            .filter(|row| row.is_dir() && row.expanded)
            .map(|row| row.path.clone())
            .collect();
        Self {
            root: root.to_string(),
            rows,
            expanded,
            truncated: false,
            error: None,
        }
    }

    /// The row whose path is `path`.
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|row| row.path == path)
    }

    /// The row whose path is the string `path`.
    pub fn index_of_str(&self, path: &str) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.path.to_string_lossy() == path)
    }

    /// Is `path` open?
    pub fn is_open(&self, path: &Path) -> bool {
        self.expanded.contains(path)
    }

    /// Open a directory: read its children and splice them in beneath it.
    ///
    /// A path that is not a directory, or is already open, is left alone —
    /// opening is idempotent so a click and a key that both fire cannot fold a
    /// directory twice.
    pub fn open(&mut self, path: &Path) {
        let Some(index) = self.index_of(path) else {
            return;
        };
        if !self.rows[index].is_dir() || self.is_open(path) {
            return;
        }
        let depth = self.rows[index].depth + 1;
        let (children, truncated) = match read_dir(path, depth) {
            Ok(read) => read,
            Err(error) => {
                self.rows[index].truncated = false;
                self.error = Some(error);
                return;
            }
        };
        self.rows[index].expanded = true;
        self.rows[index].truncated = truncated;
        self.expanded.insert(path.to_path_buf());
        // Splice: everything from `index + 1` moves down by `children.len()`.
        let tail = self.rows.split_off(index + 1);
        self.rows.extend(children);
        self.rows.extend(tail);
    }

    /// Close a directory, dropping the whole subtree it had opened.
    pub fn close(&mut self, path: &Path) {
        let Some(index) = self.index_of(path) else {
            return;
        };
        if !self.is_open(path) {
            return;
        }
        self.expanded.remove(path);
        self.rows[index].expanded = false;
        let depth = self.rows[index].depth;
        let end = self.rows[index + 1..]
            .iter()
            .position(|row| row.depth <= depth)
            .map(|offset| index + 1 + offset)
            .unwrap_or(self.rows.len());
        let dropped: Vec<PathBuf> = self.rows[index + 1..end]
            .iter()
            .filter(|row| row.is_dir())
            .map(|row| row.path.clone())
            .collect();
        for gone in dropped {
            self.expanded.remove(&gone);
        }
        self.rows.drain(index + 1..end);
    }

    /// Open or close, whichever the row is not.
    pub fn toggle(&mut self, path: &Path) {
        if self.is_open(path) {
            self.close(path);
        } else {
            self.open(path);
        }
    }

    /// Re-read everything that was open, keeping the open set.
    ///
    /// This is what `r` in the panel runs: a build that wrote new files should
    /// not need a restart to appear.
    pub fn rescan(&mut self) {
        let open: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        let root = self.root.clone();
        let mut fresh = Self::scan(&root);
        for path in open {
            if fresh.index_of(&path).is_some() {
                fresh.open(&path);
            }
        }
        *self = fresh;
    }

    /// One line describing what the tree currently holds, for the panel heading.
    pub fn counts(&self) -> (usize, usize) {
        let dirs = self.rows.iter().filter(|row| row.is_dir()).count();
        (dirs, self.rows.len() - dirs)
    }
}

/// The panel's name order: case-insensitive, then the exact bytes.
///
/// The tie-break matters: `A` and `a` compare equal once lowercased, and
/// without it the order of two such rows would follow whatever order they
/// arrived in — which is the readdir order this module must not depend on.
fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// Which names a capped listing keeps: the first `cap` in [`by_name`] order.
///
/// Selection is by name, never by read order. `read_dir` yields entries in the
/// filesystem's own order — ext4 walks a hash, APFS and NTFS are near
/// alphabetical — so slicing the raw stream would make *which* entries are
/// visible a property of the disk, not of the directory's contents, and it
/// could change between two scans of the same folder. Reading nothing but the
/// names first is also what keeps the cap cheap: only the survivors are
/// stat'ed.
fn capped_names(names: impl IntoIterator<Item = String>, cap: usize) -> Vec<String> {
    // One sort key per name, not one per comparison: a 10k-entry directory is
    // compared around 130k times, and lowercasing inside the comparator would
    // allocate twice on every one of them.
    let mut keyed: Vec<(String, String)> = names
        .into_iter()
        .map(|name| (name.to_lowercase(), name))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    keyed.truncate(cap);
    keyed.into_iter().map(|(_, name)| name).collect()
}

/// Read one directory: its entries sorted, directories first.
fn read_dir(path: &Path, depth: usize) -> Result<(Vec<FileNode>, bool), String> {
    let entries =
        std::fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))?;
    // Names only, from the directory entries themselves: which ones survive the
    // cap must be decided before anything is stat'ed (see [`capped_names`]).
    let all: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    let truncated = all.len() > MAX_ENTRIES_PER_DIR;
    let mut nodes: Vec<FileNode> = Vec::new();
    for name in capped_names(all, MAX_ENTRIES_PER_DIR) {
        let path = path.join(&name);
        // `metadata` follows a symlink: a link to a directory navigates like the
        // directory it names, which is what a reader expects from a tree.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let kind = if meta.is_dir() {
            NodeKind::Dir
        } else {
            NodeKind::File
        };
        nodes.push(FileNode {
            path,
            name,
            depth,
            kind,
            expanded: false,
            size: if kind == NodeKind::File {
                meta.len()
            } else {
                0
            },
            truncated: false,
        });
    }
    nodes.sort_by(|a, b| {
        // Directories lead, then name: the panel's order is the reader's order,
        // and re-deriving it per frame would be a second ordering to keep in
        // step.
        let by_kind = (b.kind == NodeKind::Dir).cmp(&(a.kind == NodeKind::Dir));
        by_kind.then_with(|| by_name(&a.name, &b.name))
    });
    Ok((nodes, truncated))
}

/// What a path can be previewed as: sniffed from its bytes, not its name.
///
/// An image is decided by magic bytes (`paste::sniff_image_format`), because a
/// text file named `shot.png` is not a picture. Everything else is text when it
/// decodes as UTF-8 and holds no NUL byte — the same rule `grep` uses — and
/// opaque when it is bigger than [`MAX_TEXT_PREVIEW_BYTES`].
pub fn preview_kind(path: &Path) -> PreviewKind {
    let Ok(meta) = std::fs::metadata(path) else {
        return PreviewKind::Opaque;
    };
    if !meta.is_file() {
        return PreviewKind::Opaque;
    }
    if is_image_file(path) {
        return PreviewKind::Image;
    }
    if meta.len() > MAX_TEXT_PREVIEW_BYTES {
        return PreviewKind::Opaque;
    }
    let sample = read_head(path, MAX_TEXT_PREVIEW_BYTES as usize);
    if sample.contains(&0) || std::str::from_utf8(&sample).is_err() {
        return PreviewKind::Opaque;
    }
    let is_markdown = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"));
    if is_markdown {
        PreviewKind::Markdown
    } else {
        PreviewKind::Text
    }
}

/// The pictures that sit next to `path`, in the panel's own order.
///
/// `path` must be an image the reader opened from a directory: the box steps
/// through this list so a folder of figures browses like the desktop's preview.
/// Order is the panel's (directories first, then case-insensitive by name), and
/// an image is decided by bytes rather than by extension (see [`preview_kind`]).
/// Returns the list and where `path` sits in it; an empty list means there is
/// nothing to step through — one picture in the folder, or no readable folder.
pub fn image_siblings(path: &str) -> (Vec<String>, usize) {
    let path = Path::new(path);
    let Some(parent) = path.parent() else {
        return (Vec::new(), 0);
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return (Vec::new(), 0);
    };
    let mut pictures: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let candidate = entry.path();
            if !candidate.is_file() || !is_image_file(&candidate) {
                return None;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            Some((name, candidate))
        })
        .collect();
    pictures.sort_by(|a, b| a.0.cmp(&b.0));
    let paths: Vec<String> = pictures
        .into_iter()
        .map(|(_, candidate)| candidate.to_string_lossy().into_owned())
        .collect();
    // The list exists to step *from* the picture on screen: a document opened
    // from the same folder has nothing to step through, so it gets no list
    // rather than one whose first entry is somebody else's picture.
    match paths
        .iter()
        .position(|candidate| Path::new(candidate) == path)
    {
        Some(index) => (paths, index),
        None => (Vec::new(), 0),
    }
}

/// The pictures a conversation carries, in the order it carries them, and where
/// `path` sits among them.
///
/// `candidates` is that conversation's own list — the paths its journal records,
/// oldest first — rather than a directory, because the directory lies: captures
/// pasted into every conversation are written to one clipboard directory, so a
/// folder step from a picture in this session walks into another session's
/// pictures. Repeats of one path count once (the same picture can be attached
/// twice), a candidate that is gone from disk or was never a picture is skipped,
/// and a `path` that is not in the list has nothing to step to.
pub fn conversation_siblings(path: &str, candidates: &[String]) -> (Vec<String>, usize) {
    let mut pictures: Vec<String> = Vec::new();
    for candidate in candidates {
        if pictures.contains(candidate) || !is_image_file(Path::new(candidate)) {
            continue;
        }
        pictures.push(candidate.clone());
    }
    match pictures.iter().position(|candidate| candidate == path) {
        Some(index) => (pictures, index),
        None => (Vec::new(), 0),
    }
}

/// Is the first handful of bytes an image signature? Twelve bytes are enough
/// to tell every format the preview supports from text, without reading the
/// text sample `preview_kind` needs for its second question.
fn is_image_file(path: &Path) -> bool {
    crate::paste::sniff_image_format(&read_head(path, 12)).is_some()
}

fn read_head(path: &Path, limit: usize) -> Vec<u8> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut buffer: Vec<u8> = Vec::with_capacity(limit.min(64 * 1024));
    let _ = file.take(limit as u64).read_to_end(&mut buffer);
    buffer
}

/// A short human size for a row's tail (`1.2k`, `3.4M`).
pub fn short_size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("G", 1 << 30), ("M", 1 << 20), ("k", 1 << 10)];
    for (suffix, scale) in UNITS {
        if bytes >= scale {
            return format!("{:.1}{suffix}", bytes as f64 / scale as f64);
        }
    }
    format!("{bytes}b")
}

#[cfg(test)]
mod tests {
    /// The preview box steps through the folder the picture was opened from.
    #[test]
    fn image_siblings_lists_the_pictures_beside_one() {
        let root = std::env::temp_dir().join(format!("future-siblings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Two pictures, a text file and a directory: only the pictures count,
        // and they keep the panel's order (case-insensitive by name).
        std::fs::write(root.join("b.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(root.join("A.PNG"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(root.join("notes.md"), b"# notes\n").unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();

        let open = root.join("b.png");
        let (list, index) = super::image_siblings(&open.to_string_lossy());
        let names: Vec<String> = list
            .iter()
            .map(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["A.PNG", "b.png"]);
        assert_eq!(index, 1, "the opened picture's own place");
        // A lone picture has nothing to step to, and a missing folder is not an
        // error: the box simply has no steps.
        let (empty, at) = super::image_siblings(&root.join("notes.md").to_string_lossy());
        assert!(empty.is_empty());
        assert_eq!(at, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    use super::*;

    /// A conversation's pictures step through its own list, skipping a path that
    /// is gone, a file that only looks like a picture, and a repeat.
    #[test]
    fn conversation_siblings_lists_only_the_conversations_pictures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let picture = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
            path.to_string_lossy().into_owned()
        };
        let first = picture("a.png");
        let second = picture("b.png");
        let missing = dir.path().join("gone.png").to_string_lossy().into_owned();
        let text = dir.path().join("notes.md").to_string_lossy().into_owned();
        std::fs::write(&text, b"# notes\n").unwrap();
        // The same picture attached twice is one place to stand, not two.
        let candidates = vec![first.clone(), missing, text, second.clone(), first.clone()];

        let (list, index) = super::conversation_siblings(&second, &candidates);
        assert_eq!(list, vec![first, second.clone()], "this list, and only it");
        assert_eq!(index, 1, "the opened picture's own place");

        // A path the conversation does not carry has nothing to step to — even
        // though it sits in the same directory as these pictures.
        let outsider = picture("elsewhere.png");
        let (empty, at) = super::conversation_siblings(&outsider, &candidates);
        assert!(empty.is_empty());
        assert_eq!(at, 0);
    }

    fn tree_fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::create_dir(dir.path().join("src").join("deep")).unwrap();
        std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("src").join("deep").join("x.txt"), "x").unwrap();
        std::fs::write(dir.path().join("README.md"), "# hi\n").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "hello\n").unwrap();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(dir.path().join("fake.png"), "not a picture\n").unwrap();
        dir
    }

    fn root_of(dir: &tempfile::TempDir) -> String {
        dir.path().to_string_lossy().to_string()
    }

    #[test]
    fn a_scan_lists_one_level_directories_first() {
        let dir = tree_fixture();
        let tree = FileTree::scan(&root_of(&dir));
        let names: Vec<&str> = tree.rows().iter().map(|row| row.name.as_str()).collect();
        // Directories lead; files follow, case-insensitively.
        assert_eq!(names[0], "src");
        assert!(names.contains(&"README.md"), "{names:?}");
        assert!(names.contains(&"notes.txt"), "{names:?}");
        // Only the first level: `main.rs` is inside `src`.
        assert!(!names.contains(&"main.rs"), "{names:?}");
        assert!(tree.rows().iter().all(|row| row.depth == 0));
    }

    #[test]
    fn opening_a_directory_splices_its_children_and_closing_drops_them() {
        let dir = tree_fixture();
        let mut tree = FileTree::scan(&root_of(&dir));
        let src = dir.path().join("src");
        let index = tree.index_of(&src).expect("src");
        tree.open(&src);
        assert!(tree.is_open(&src));
        assert!(tree.rows()[index].expanded);
        // Children sit directly under their directory, indented by one.
        assert_eq!(tree.rows()[index + 1].depth, 1);
        assert_eq!(tree.rows()[index + 1].name, "deep");
        assert_eq!(tree.rows()[index + 2].name, "main.rs");
        // …and nothing beyond them moved out of place.
        assert!(tree
            .rows()
            .iter()
            .any(|row| row.name == "README.md" && row.depth == 0));

        // Opening is idempotent: a click and a key cannot double the children.
        let before = tree.rows().len();
        tree.open(&src);
        assert_eq!(tree.rows().len(), before);

        // Closing removes the children (and the nested open set with them).
        tree.open(&dir.path().join("src").join("deep"));
        tree.close(&src);
        assert!(!tree.is_open(&src));
        assert!(!tree.is_open(&dir.path().join("src").join("deep")));
        assert!(tree.rows().iter().all(|row| row.depth == 0));
    }

    #[test]
    fn a_closed_parent_forgets_the_directories_it_had_open() {
        let dir = tree_fixture();
        let mut tree = FileTree::scan(&root_of(&dir));
        let src = dir.path().join("src");
        let deep = src.join("deep");
        tree.open(&src);
        tree.open(&deep);
        assert!(tree.is_open(&deep));
        tree.toggle(&src);
        assert!(!tree.is_open(&deep), "a hidden row cannot stay open");
        // Toggling back opens the parent only; the child stays closed until it
        // is opened again.
        tree.toggle(&src);
        assert!(tree.is_open(&src) && !tree.is_open(&deep));
    }

    #[test]
    fn a_rescan_keeps_what_was_open() {
        let dir = tree_fixture();
        let mut tree = FileTree::scan(&root_of(&dir));
        let src = dir.path().join("src");
        tree.open(&src);
        std::fs::write(src.join("new.rs"), "// new\n").unwrap();
        tree.rescan();
        assert!(tree.is_open(&src));
        let rows = tree.rows();
        assert!(rows.iter().any(|row| row.name == "new.rs"), "{rows:?}");
    }

    #[test]
    fn an_empty_or_missing_root_says_so_instead_of_panicking() {
        let tree = FileTree::scan("");
        assert!(tree.is_empty());
        assert_eq!(tree.error, None, "no workspace is not an error");
        let tree = FileTree::scan("/definitely/not/here/at/all");
        assert!(tree.is_empty());
        assert!(tree.error.is_some());
    }

    #[test]
    fn a_preview_kind_is_decided_by_bytes_and_the_cap() {
        let dir = tree_fixture();
        let png = dir.path().join("real.png");
        std::fs::write(&png, png_bytes()).unwrap();
        assert_eq!(preview_kind(&png), PreviewKind::Image);
        // A text file named `.png` is text, not a broken picture.
        assert_eq!(
            preview_kind(&dir.path().join("fake.png")),
            PreviewKind::Text
        );
        assert_eq!(
            preview_kind(&dir.path().join("README.md")),
            PreviewKind::Markdown
        );
        assert_eq!(
            preview_kind(&dir.path().join("notes.txt")),
            PreviewKind::Text
        );
        assert_eq!(
            preview_kind(&dir.path().join("blob.bin")),
            PreviewKind::Opaque
        );
        assert_eq!(preview_kind(&dir.path().join("src")), PreviewKind::Opaque);

        // Past the cap even a text file is not previewed.
        let big = dir.path().join("big.log");
        std::fs::write(&big, "y".repeat(MAX_TEXT_PREVIEW_BYTES as usize + 1)).unwrap();
        assert_eq!(preview_kind(&big), PreviewKind::Opaque);
    }

    #[test]
    fn a_size_reads_in_three_quarters_of_a_cell() {
        assert_eq!(short_size(999), "999b");
        assert_eq!(short_size(1024), "1.0k");
        assert_eq!(short_size(1024 * 1024 * 2), "2.0M");
        assert_eq!(short_size(3 * (1 << 30)), "3.0G");
    }

    /// A 1×1 PNG: the smallest real picture, enough for the sniffer.
    fn png_bytes() -> Vec<u8> {
        const B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==";
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(B64)
            .expect("fixture")
    }

    /// Only `Opaque` is nothing to show; every other kind has something to draw.
    #[test]
    fn every_preview_kind_but_opaque_shows_something() {
        let kinds = [
            (PreviewKind::Image, true),
            (PreviewKind::Markdown, true),
            (PreviewKind::Text, true),
            (PreviewKind::Opaque, false),
        ];
        for (kind, shows) in kinds {
            assert_eq!(kind.shows_something(), shows, "{kind:?}");
        }
    }

    /// The heading's two numbers: directories among the painted rows, then files.
    #[test]
    fn the_heading_counts_directories_and_files_among_the_painted_rows() {
        let dir = tree_fixture();
        let tree = FileTree::scan(&root_of(&dir));
        // One directory (`src`) and four files at the root — `src`'s children are
        // not painted until it is opened.
        assert_eq!(tree.counts(), (1, 4));
        let src = dir.path().join("src");
        let mut open = tree;
        open.open(&src);
        // `src` holds one directory (`deep`) and one file (`main.rs`).
        assert_eq!(open.counts(), (2, 5));
    }

    /// `index_of_str` is the string-accepting twin of `index_of`: the row whose
    /// *path* it names, not whose file name it names.
    #[test]
    fn a_row_is_found_by_its_whole_path_as_a_string() {
        let dir = tree_fixture();
        let tree = FileTree::scan(&root_of(&dir));
        let readme = dir.path().join("README.md");
        assert_eq!(
            tree.index_of_str(&readme.to_string_lossy()),
            tree.index_of(&readme)
        );
        assert_eq!(
            tree.index_of_str("README.md"),
            None,
            "a bare name is not a path"
        );
        assert_eq!(tree.index_of_str("/no/such/row"), None);
    }

    /// Opening a row that is not there, or whose directory has gone away, leaves
    /// the tree as it was and — for the gone directory — says why.
    #[test]
    fn opening_a_missing_row_is_a_no_op_and_a_vanished_directory_is_an_error() {
        let dir = tree_fixture();
        let mut tree = FileTree::scan(&root_of(&dir));
        let painted = tree.rows().len();
        tree.open(&dir.path().join("not-painted"));
        assert_eq!(tree.rows().len(), painted);
        assert_eq!(tree.error, None);

        // A directory that was scanned and then removed: the row is still
        // painted, so the read is attempted and fails.
        std::fs::create_dir(dir.path().join("later")).unwrap();
        let mut tree = FileTree::scan(&root_of(&dir));
        let later = dir.path().join("later");
        assert!(tree.index_of(&later).is_some());
        std::fs::remove_dir(&later).unwrap();
        tree.open(&later);
        assert!(!tree.is_open(&later), "an unreadable directory is not open");
        assert!(tree.error.is_some(), "{:?}", tree.error);
        assert!(!tree.rows()[tree.index_of(&later).unwrap()].expanded);
    }

    /// Closing a row that is not there, or one that is already closed, is a no-op
    /// — a click on a folded directory cannot unfold it.
    #[test]
    fn closing_a_missing_or_already_closed_row_is_a_no_op() {
        let dir = tree_fixture();
        let mut tree = FileTree::scan(&root_of(&dir));
        let src = dir.path().join("src");
        tree.close(&dir.path().join("not-painted"));
        tree.close(&src);
        assert!(!tree.is_open(&src));
        assert!(tree.rows().iter().all(|row| row.depth == 0));
        assert_eq!(tree.rows().len(), 5);
    }

    /// A capped listing keeps the same names whatever order the filesystem
    /// hands them over in — the order ext4's readdir hashes them into is not the
    /// panel's order, and it is not stable between two scans of one folder.
    #[test]
    fn a_cap_keeps_the_same_names_whatever_order_they_arrive_in() {
        let names: Vec<String> = (0..super::MAX_ENTRIES_PER_DIR + 12)
            .map(|index| format!("f{index:04}.txt"))
            .collect();
        let cap = super::MAX_ENTRIES_PER_DIR;
        // The same directory as three different filesystems would list it:
        // alphabetical, reversed, and a hash-looking shuffle.
        let mut reversed = names.clone();
        reversed.reverse();
        let mut shuffled = names.clone();
        shuffled.rotate_left(7);
        shuffled.reverse();
        shuffled.swap(0, 300);
        let orders = [names.clone(), reversed, shuffled];

        let kept = orders
            .iter()
            .map(|order| super::capped_names(order.clone(), cap))
            .collect::<Vec<_>>();
        for (index, other) in kept.iter().enumerate().skip(1) {
            assert_eq!(
                kept[0], *other,
                "order {index} kept different names than order 0"
            );
        }
        // Which is exactly the first `cap` names in the panel's own order —
        // here the last twelve would have filled a read-order slice in some
        // of those orders.
        let mut expected = names.clone();
        expected.sort_by(|a, b| super::by_name(a, b));
        expected.truncate(cap);
        assert_eq!(kept[0], expected);
    }

    /// A directory with more entries than the panel lists says so, and stops at
    /// the cap instead of painting every one of them.
    #[test]
    fn a_directory_past_the_cap_is_truncated_at_the_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        for index in 0..MAX_ENTRIES_PER_DIR + 3 {
            std::fs::write(dir.path().join(format!("f{index:04}.txt")), "x").unwrap();
        }
        let tree = FileTree::scan(&root_of(&dir));
        assert_eq!(tree.rows().len(), MAX_ENTRIES_PER_DIR);
        assert!(tree.truncated, "the heading says the listing was cut");
    }

    /// A broken symlink cannot be named with a size, so it is not a row; the
    /// files beside it still are.
    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_is_not_a_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("real.txt"), "x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("dead.txt")).unwrap();
        let tree = FileTree::scan(&root_of(&dir));
        let names: Vec<&str> = tree.rows().iter().map(|row| row.name.as_str()).collect();
        assert!(names.contains(&"real.txt"), "{names:?}");
        assert!(!names.contains(&"dead.txt"), "{names:?}");
        assert_eq!(tree.counts(), (0, 1));
    }

    /// A path with no parent, or one whose parent cannot be read, has nothing to
    /// step through — not the directory the process happens to be in.
    #[test]
    fn a_picture_with_no_readable_folder_has_nothing_to_step_through() {
        assert_eq!(image_siblings("/"), (Vec::new(), 0));
        assert_eq!(image_siblings(""), (Vec::new(), 0));
        assert_eq!(image_siblings("/no/such/folder/a.png"), (Vec::new(), 0));
        let dir = tree_fixture();
        std::fs::write(dir.path().join("one.png"), png_bytes()).unwrap();
        let only = dir.path().join("one.png").to_string_lossy().into_owned();
        assert_eq!(image_siblings(&only), (vec![only.clone()], 0));
    }
}
