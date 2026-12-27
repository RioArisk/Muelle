//! Fallbacks for AppsFolder items whose Shell icon is the default blank file.
//! All disk and registry reads run on the icon worker. Never launch a target.

use std::path::Path;
use std::sync::OnceLock;

use muelle_shell::icons::{IconImage, load_icon_at};
use muelle_shell::{pins, tracker};
use windows::Win32::UI::Shell::{
    SHGSI_ICONLOCATION, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_DOCNOASSOC,
};

fn document_icon(size: u32) -> Option<IconImage> {
    let mut stock = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Valid sized output; only the resource location is requested.
    unsafe { SHGetStockIconInfo(SIID_DOCNOASSOC, SHGSI_ICONLOCATION, &mut stock) }.ok()?;
    let end = stock.szPath.iter().position(|&c| c == 0)?;
    load_icon_at(
        &String::from_utf16_lossy(&stock.szPath[..end]),
        stock.iIcon,
        size,
    )
    .ok()
}

fn same_document(image: &IconImage, stock: &IconImage) -> bool {
    if image.width != stock.width
        || image.height != stock.height
        || image.bgra.len() != stock.bgra.len()
        || image.bgra.is_empty()
    {
        return false;
    }
    // Shell resamples the 64 px page differently from direct extraction.
    // Reject coloured logos and compare the entire premultiplied image,
    // including transparency. Do not classify by lack of colour alone.
    let mut remaining = image.bgra.len() * 18;
    for (pixel, expected) in image.bgra.chunks_exact(4).zip(stock.bgra.chunks_exact(4)) {
        if pixel[0].abs_diff(pixel[1]) > 12 || pixel[1].abs_diff(pixel[2]) > 12 {
            return false;
        }
        for (left, right) in pixel.iter().zip(expected) {
            let Some(next) = remaining.checked_sub(left.abs_diff(*right) as usize) else {
                return false;
            };
            remaining = next;
        }
    }
    true
}

fn placeholder(image: &IconImage) -> bool {
    static SMALL: OnceLock<Option<IconImage>> = OnceLock::new();
    static NORMAL: OnceLock<Option<IconImage>> = OnceLock::new();
    static LARGE: OnceLock<Option<IconImage>> = OnceLock::new();
    let cache = match image.width {
        48 => &SMALL,
        64 => &NORMAL,
        128 => &LARGE,
        _ => return false,
    };
    cache
        .get_or_init(|| document_icon(image.width))
        .as_ref()
        .is_some_and(|stock| same_document(image, stock))
}

fn steam_id(id: &str) -> Option<u32> {
    let digits = id
        .strip_prefix("steam://rungameid/")
        .or_else(|| id.strip_prefix("steam://run/"))?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n != 0)
}

fn resource(path: &str, index: i32, size: u32) -> Option<IconImage> {
    if !crate::index::fixed_path(path) {
        return None;
    }
    load_icon_at(path, index, size)
        .ok()
        .filter(|icon| !placeholder(icon))
}

// Prefer a matching program name or the game's own launcher. Otherwise accept
// only one plausible executable in the install root. Never recurse or run it.
fn steam_exe(folder: &Path, size: u32) -> Option<IconImage> {
    let stem = folder.file_name()?.to_str()?;
    for name in [format!("{stem}.exe"), "launcher.exe".into()] {
        let path = folder.join(name);
        if path.is_file()
            && let Some(icon) = resource(path.to_str()?, 0, size)
        {
            return Some(icon);
        }
    }
    let mut files = std::fs::read_dir(folder).ok()?.flatten().filter(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        tracker::is_program(&name)
            && ![
                "setup", "install", "unins", "crash", "redist", "update", "helper",
            ]
            .iter()
            .any(|s| name.starts_with(s))
            && entry.file_type().is_ok_and(|t| t.is_file())
    });
    let only = files.next()?.path();
    if files.next().is_some() {
        return None;
    }
    resource(only.to_str()?, 0, size)
}

fn steam_icon(app: u32, size: u32) -> Option<IconImage> {
    let (icon, folder) = crate::uninstall::steam_assets(app)?;
    if let Some(icon) = icon {
        let (path, index) = icon
            .rsplit_once(',')
            .and_then(|(p, i)| i.trim().parse().ok().map(|i| (p, i)))
            .unwrap_or((&icon, 0));
        if let Some(image) = resource(path.trim().trim_matches('"'), index, size) {
            return Some(image);
        }
    }
    let folder = folder.as_deref()?.trim_matches('"');
    if !crate::index::fixed_path(folder) {
        return None;
    }
    steam_exe(Path::new(folder), size)
}

pub(super) fn resolve(target: &str, size: u32, shell: Option<IconImage>) -> Option<IconImage> {
    let Some(id) = target.strip_prefix("shell:AppsFolder\\") else {
        return shell;
    };
    let game = steam_id(id);
    if game.is_none() && !tracker::is_program(id) {
        return shell;
    }
    if shell.as_ref().is_some_and(|image| !placeholder(image)) {
        return shell;
    }
    if let Some(app) = game {
        return steam_icon(app, size).or(shell);
    }
    if !crate::index::fixed_path(id) {
        return shell;
    }
    pins::program_custom_icon(id)
        .and_then(|(path, index)| resource(&path, index, size))
        .or_else(|| resource(id, 0, size))
        .or(shell)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_direct_steam_app_ids() {
        assert_eq!(steam_id("steam://rungameid/431960"), Some(431960));
        assert_eq!(steam_id("steam://run/123"), Some(123));
        for bad in [
            "steam://run/0",
            "steam://run/1/extra",
            "steam://run/../a",
            "steam://run/+9",
            "https://example.com/",
        ] {
            assert_eq!(steam_id(bad), None);
        }
    }

    #[test]
    fn preserves_monochrome_apps_and_coloured_logos() {
        let image = |bgra: [u8; 4]| IconImage {
            width: 1,
            height: 1,
            bgra: bgra.to_vec(),
        };
        let page = image([255; 4]);
        assert!(same_document(&image([251, 251, 251, 255]), &page));
        assert!(!same_document(&image([55, 55, 55, 255]), &page));
        assert!(!same_document(&image([210, 255, 255, 255]), &page));
        assert_eq!(
            resolve("shell:AppsFolder\\Package!App", 64, Some(page.clone())),
            Some(page)
        );
    }
}
