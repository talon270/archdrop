//! ITEMS · turn paths or the clipboard into one offer for the phone.
//! Public: Offer, Item, from_paths, from_clipboard
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Serialize;
use tokio::process::Command;
use url::Url;

use crate::phone::Payload;

/// More text than this is a file, not a note. The phone holds a text in memory.
const LONGEST_TEXT: usize = 512 * 1024;

/// One row in the window.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// Never the copied text itself: it can be a password.
    pub name: String,
    pub size: u64,
}

#[derive(Debug)]
pub struct Offer {
    pub payload: Payload,
    pub items: Vec<Item>,
    /// Why some of the given paths are not in the offer.
    pub skipped: Vec<String>,
    /// A picture from the clipboard lives here until it is sent.
    temporary: Option<PathBuf>,
}

impl Drop for Offer {
    fn drop(&mut self) {
        if let Some(path) = &self.temporary {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn offer(payload: Payload, name: &str, size: usize) -> Offer {
    let items = vec![Item { name: name.into(), size: size as u64 }];
    Offer { payload, items, skipped: vec![], temporary: None }
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

pub fn from_paths(paths: Vec<PathBuf>) -> Result<Offer, String> {
    let (mut files, mut items, mut skipped) = (vec![], vec![], vec![]);
    for path in paths {
        // Quick Share takes a path as text, so a name that is not valid text cannot be opened again.
        let problem = if path.to_str().is_none() {
            Some("has a name that is not valid text")
        } else if path.is_dir() {
            Some("is a folder. Zip it first")
        } else if !path.exists() {
            Some("does not exist any more")
        } else if !path.is_file() || std::fs::File::open(&path).is_err() {
            Some("cannot be read")
        } else {
            None
        };
        match problem {
            Some(why) => skipped.push(format!("{} {why}", name(&path))),
            None => {
                items.push(Item { name: name(&path), size: path.metadata().map_or(0, |m| m.len()) });
                files.push(path);
            }
        }
    }
    if files.is_empty() {
        return Err(if skipped.is_empty() { "No file was given.".into() } else { format!("{}.", skipped.join(". ")) });
    }
    Ok(Offer { payload: Payload::Files(files), items, skipped, temporary: None })
}

pub async fn from_clipboard() -> Result<Offer, String> {
    let empty = || "The clipboard is empty. Copy something first.".to_string();
    let types = paste(&["--list-types"]).await.ok_or_else(empty)?;
    let types = String::from_utf8_lossy(&types).into_owned();
    let has = |start: &str| types.lines().find(|t| t.starts_with(start));

    // Files copied in Thunar. A web page can also offer a uri-list, with links in it.
    if has("text/uri-list").is_some() {
        let list = paste(&["--no-newline", "--type", "text/uri-list"]).await.unwrap_or_default();
        let files = file_uris(&String::from_utf8_lossy(&list));
        if !files.is_empty() {
            return from_paths(files);
        }
    }
    // Text before pictures: a copied spreadsheet cell offers both, and the text is what you see.
    if has("text/plain").or(has("UTF8_STRING")).is_some() {
        let raw = paste(&["--no-newline", "--type", "text"]).await.ok_or_else(empty)?;
        return from_text(String::from_utf8_lossy(&raw).into_owned());
    }
    if let Some(kind) = has("image/png").or(has("image/")) {
        let picture = paste(&["--type", kind]).await.ok_or_else(empty)?;
        let dir = cache_dir()?;
        let ending = kind["image/".len()..].split(['+', ';']).next().unwrap_or("png");
        let path = dir.join(format!("clipboard-{}.{ending}", stamp().await));
        std::fs::write(&path, &picture).map_err(|e| format!("The copied picture could not be stored: {e}"))?;
        let mut offer = offer(Payload::Files(vec![path.clone()]), "Copied picture", picture.len());
        offer.temporary = Some(path);
        return Ok(offer);
    }
    Err("androp cannot send this kind of copied content. It sends files, pictures, links and text.".into())
}

fn from_text(text: String) -> Result<Offer, String> {
    if text.trim().is_empty() {
        return Err("The clipboard is empty. Copy something first.".into());
    }
    if text.len() > LONGEST_TEXT {
        return Err("The copied text is longer than 512 KB. Save it as a file and send that.".into());
    }
    let one = text.trim();
    let link = !one.contains(char::is_whitespace)
        && Url::parse(one).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    if link {
        return Ok(offer(Payload::Link(one.into()), "Copied link", one.len()));
    }
    let (name, size) = (format!("Copied text, {} characters", text.chars().count()), text.len());
    Ok(offer(Payload::Text(text), &name, size))
}

fn file_uris(list: &str) -> Vec<PathBuf> {
    list.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Url::parse(line.trim()).ok()?.to_file_path().ok())
        .collect()
}

async fn paste(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("wl-paste").args(args).stderr(Stdio::null()).output().await.ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

fn cache_dir() -> Result<PathBuf, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
    let dir = PathBuf::from(home).join(".cache/androp");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{} cannot be made: {e}", dir.display()))?;
    Ok(dir)
}

/// Local time for a file name, from `date`: the standard library knows no time zones.
async fn stamp() -> String {
    let out = Command::new("date").arg("+%Y%m%d-%H%M%S").output().await;
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_a_link_only_when_it_is_nothing_else() {
        let kind = |s: &str| from_text(s.into()).unwrap().payload.clone();
        assert!(matches!(kind(" https://a.in/b?c=1 \n"), Payload::Link(l) if l == "https://a.in/b?c=1"));
        assert!(matches!(kind("see https://a.in"), Payload::Text(_)));
        assert!(matches!(kind("mailto:a@b.in"), Payload::Text(_)));
        assert!(matches!(kind("नमस्ते"), Payload::Text(_)));
        assert!(from_text(" \n".into()).is_err());
        assert!(from_text("x".repeat(LONGEST_TEXT + 1)).is_err());
        let secret = from_text("hunter2".into()).unwrap();
        assert_eq!(secret.items, [Item { name: "Copied text, 7 characters".into(), size: 7 }]);
    }

    #[test]
    fn copied_files_are_decoded() {
        let list = "# from Thunar\r\nfile:///tmp/a%20b.txt\r\nhttps://a.in/x\r\nfile:///tmp/%E0%A4%A8.txt\r\n";
        assert_eq!(file_uris(list), [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/न.txt")]);
    }

    #[test]
    fn a_folder_and_a_missing_file_are_named_not_sent() {
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let offer = from_paths(vec![here.join("Cargo.toml"), here.clone(), here.join("gone")]).unwrap();
        assert_eq!(offer.items.len(), 1);
        assert_eq!(offer.items[0].name, "Cargo.toml");
        assert!(offer.items[0].size > 100);
        assert_eq!(offer.skipped, ["src-tauri is a folder. Zip it first", "gone does not exist any more"]);
        assert!(from_paths(vec![here]).unwrap_err().contains("Zip it first"));
        assert!(from_paths(vec![]).is_err());
    }
}
