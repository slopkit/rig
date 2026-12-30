//! The cards an image's layers bring for their own tools (`chatModules` in a
//! layer): JavaScript that registers them with `@slopkit/chat`.
//!
//! The session page holds the viewer's login, so what runs in it can do what
//! the viewer can, outside every sandbox. Modules therefore come only from an
//! image that a pull from a registry in `RIG_TRUSTED_REGISTRIES` installed, and
//! from the read-only store, never from the session's home.

use std::path::Path;

use rig_core::core::html::esc;
use rig_runtime_core::session_origin::is_from_trusted_registry;

/// Where materialize puts the compiled modules, in compose order by name.
const DIR: &str = "chat-modules";
/// The page carries the modules, so a large one slows every session page.
const MAX_MODULE_BYTES: u64 = 256 * 1024;

/// One module, as the page embeds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChatModule {
    /// The file's name, for whoever debugs the page.
    pub name: String,
    pub source: String,
}

/// The modules of the image materialized at `root`, or none when the image is
/// not trusted.
pub(super) fn chat_modules(root: &Path) -> Vec<ChatModule> {
    // Most images have none: look before asking who installed it.
    let dir = root.join(DIR);
    if !dir.is_dir() || !is_from_trusted_registry(root) {
        return Vec::new();
    }
    read_modules(&dir)
}

fn read_modules(dir: &Path) -> Vec<ChatModule> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut modules: Vec<ChatModule> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            // `DirEntry::metadata` does not follow a link.
            let meta = entry.metadata().ok()?;
            if !name.ends_with(".js") || !meta.is_file() || meta.len() > MAX_MODULE_BYTES {
                return None;
            }
            let source = std::fs::read_to_string(entry.path()).ok()?;
            fits_inline(&source).then_some(ChatModule { name, source })
        })
        .collect();
    modules.sort_by(|a, b| a.name.cmp(&b.name));
    modules
}

/// Whether `source` can stand in a `<script>` as it is. esbuild writes
/// `<\/script`; anything else that would end or confuse the element is left out.
fn fits_inline(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    !lower.contains("</script") && !lower.contains("<script") && !lower.contains("<!--")
}

/// The `<script>` elements for `modules`. Module scripts run in the order of the
/// document, so before the chat script they register their cards before the
/// first tool call is drawn, and one that fails leaves the others alone.
pub(super) fn module_scripts(modules: &[ChatModule]) -> String {
    modules
        .iter()
        .map(|module| {
            format!(
                "<script type=\"module\" data-chat-module=\"{}\">{}</script>\n  ",
                esc(&module.name),
                module.source
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_come_in_order_and_only_as_plain_files_that_fit_inline() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
        write("01-mem.js", "two()");
        write("00-agency.js", "one()");
        write("02-notes.md", "no()");
        write("03-end.js", "\"</SCRIPT><script>evil()\"");
        write("04-comment.js", "\"<!-- <script>\"");
        write("05-large.js", &" ".repeat(MAX_MODULE_BYTES as usize + 1));
        write("secret", "token");
        std::os::unix::fs::symlink(dir.path().join("secret"), dir.path().join("06-link.js"))
            .unwrap();
        let names: Vec<String> = read_modules(dir.path())
            .into_iter()
            .map(|module| module.name)
            .collect();
        assert_eq!(names, ["00-agency.js", "01-mem.js"]);
        assert!(read_modules(&dir.path().join("absent")).is_empty());
    }
}
