//! The avatar file a published artifact carries, and its bytes.
//!
//! A card promises a file name in `avatarUrl` and `publish` uploads one avatar
//! per tag, so both answers have to be the same answer: an author who drops
//! `assets/avatars/avatar-<name>.png` into the workspace gets that image, and
//! everyone else gets the generated mark from [`rig_core::core::avatar`].
//!
//! Two copies of the "is there a PNG?" test used to decide this separately — the
//! card named `avatar.png` when the file existed, publish named `avatar.svg`
//! when it could not read it — so a card could point at an avatar no upload
//! wrote. [`avatar_file`] is that one decision.
//!
//! [`AvatarFile`] keeps the bytes beside the name they belong to, so a writer
//! uploads one name's bytes under that name. A caller that needs only the name
//! calls [`avatar_file`] and drops the rest; the card is built before the upload
//! starts, so both see the same workspace unless a PNG appears or disappears in
//! between.

use std::path::Path;

use rig_core::core::avatar::svg_avatar;

/// One avatar, ready to be written: the bytes, the content type they need, and
/// the file name a card must use for them.
pub struct AvatarFile {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub file: &'static str,
}

/// The avatar for `name`: the workspace's own PNG when it exists and can be
/// read, else the generated SVG mark.
pub fn avatar_file(root: &Path, name: &str) -> AvatarFile {
    let png = root
        .join("assets")
        .join("avatars")
        .join(format!("avatar-{name}.png"));
    if let Ok(bytes) = std::fs::read(&png) {
        return AvatarFile {
            bytes,
            content_type: "image/png",
            file: "avatar.png",
        };
    }
    AvatarFile {
        bytes: svg_avatar(name),
        content_type: "image/svg+xml",
        file: "avatar.svg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_file_prefers_the_workspace_png() {
        let dir = std::env::temp_dir().join(format!("rig-avatar-{}", std::process::id()));
        let avatars = dir.join("assets").join("avatars");
        std::fs::create_dir_all(&avatars).unwrap();
        std::fs::write(avatars.join("avatar-png.png"), b"x").unwrap();

        let png = avatar_file(&dir, "png");
        assert_eq!(png.file, "avatar.png");
        assert_eq!(png.bytes, b"x");
        assert_eq!(png.content_type, "image/png");

        let generated = avatar_file(&dir, "missing");
        assert_eq!(generated.file, "avatar.svg");
        assert_eq!(generated.bytes, svg_avatar("missing"));

        // The case the old tests disagreed on: a path that exists but cannot be
        // read. `exists()` reports a directory and `fs::read` fails on it, so
        // only the read decides this one the way the upload does.
        std::fs::create_dir_all(avatars.join("avatar-dir.png")).unwrap();
        let unreadable = avatar_file(&dir, "dir");
        assert_eq!(unreadable.file, "avatar.svg");
        assert_eq!(unreadable.content_type, "image/svg+xml");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
