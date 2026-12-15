//! The panel host runtime and the files `future panel new` scaffolds.
//!
//! The TypeScript runtime is compiled into the binary and written to
//! `<panels>/.runtime/<version>/` on first use. That keeps development and
//! packaged builds identical and avoids a Tauri resource path that differs per
//! platform. Bump [`RUNTIME_VERSION`] whenever `runtime/main.ts` changes.

use std::path::{Path, PathBuf};

use crate::Error;

const RUNTIME_VERSION: &str = "13";

const MAIN_TS: &str = include_str!("runtime/main.ts");
const RUNTIME_PACKAGE: &str = r#"{"type":"module","private":true}
"#;

/// Panels are ES modules; a `package.json` at the root makes Node treat every
/// panel's `.ts` file as one (`node --experimental-strip-types`).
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
