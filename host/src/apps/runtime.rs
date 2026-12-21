//! The app host runtime and the files `future app new` scaffolds.
//!
//! The TypeScript runtime is compiled into the binary and written to
//! `<apps>/.runtime/<version>/` on first use. That keeps development and
//! packaged builds identical and avoids a Tauri resource path that differs per
//! platform. Bump [`RUNTIME_VERSION`] whenever `runtime/main.ts` or
//! `runtime/worker.ts` changes.

use std::path::{Path, PathBuf};

use crate::Error;

const RUNTIME_VERSION: &str = "21";

const MAIN_TS: &str = include_str!("runtime/main.ts");
const WORKER_TS: &str = include_str!("runtime/worker.ts");
const RUNTIME_PACKAGE: &str = r#"{"type":"module","private":true}
"#;

/// Apps are ES modules; a `package.json` at the root makes Node treat every
/// app's `.ts` file as one (`node --experimental-strip-types`).
const ROOT_PACKAGE: &str = r#"{"type":"module","private":true}
"#;

pub const TEMPLATE_INDEX: &str = include_str!("templates/index.html");
pub const TEMPLATE_APP_JS: &str = include_str!("templates/app.js");
pub const TEMPLATE_STYLE_CSS: &str = include_str!("templates/style.css");
pub const TEMPLATE_SERVER_TS: &str = include_str!("templates/server.ts");

fn write_if_changed(path: &Path, contents: &str) -> Result<(), Error> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == contents {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)?;
    Ok(())
}

/// Extract the runtime and return the path to its entry point.
pub fn ensure_runtime(root: &Path) -> Result<PathBuf, Error> {
    let dir = root.join(".runtime").join(RUNTIME_VERSION);
    let main = dir.join("main.ts");
    write_if_changed(&main, MAIN_TS)?;
    write_if_changed(&dir.join("worker.ts"), WORKER_TS)?;
    write_if_changed(&dir.join("package.json"), RUNTIME_PACKAGE)?;
    let root_package = root.join("package.json");
    if !root_package.exists() {
        std::fs::create_dir_all(root)?;
        std::fs::write(&root_package, ROOT_PACKAGE)?;
    }
    Ok(main)
}

pub fn runtime_main(root: &Path) -> PathBuf {
    root.join(".runtime").join(RUNTIME_VERSION).join("main.ts")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("futureos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn ensure_runtime_extracts_the_versioned_entry_once() {
        let root = temp_root("runtime-extract");
        let main = ensure_runtime(&root).unwrap();
        assert_eq!(main, runtime_main(&root));
        assert_eq!(
            main,
            root.join(".runtime").join(RUNTIME_VERSION).join("main.ts")
        );
        assert!(main.is_file());
        assert!(root
            .join(".runtime")
            .join(RUNTIME_VERSION)
            .join("worker.ts")
            .is_file());
        assert!(root
            .join(".runtime")
            .join(RUNTIME_VERSION)
            .join("package.json")
            .is_file());
        assert!(root.join("package.json").is_file());

        // Same content: the entry is not rewritten on the next call.
        let first = std::fs::metadata(&main).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(ensure_runtime(&root).unwrap(), main);
        assert_eq!(first, std::fs::metadata(&main).unwrap().modified().unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_existing_root_package_is_left_alone() {
        let root = temp_root("runtime-package");
        std::fs::create_dir_all(&root).unwrap();
        let package = root.join("package.json");
        std::fs::write(&package, "{\"custom\":true}\n").unwrap();
        ensure_runtime(&root).unwrap();
        assert_eq!(
            std::fs::read_to_string(&package).unwrap(),
            "{\"custom\":true}\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
