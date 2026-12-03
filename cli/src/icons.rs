//! Project icons: the picture a client draws beside a window, chosen by the
//! person for a folder and everything under it.
//!
//! They live in `~/.config/attache-icons.toml`, a file the person (or an
//! agent they ask) writes by hand — this program only reads it:
//!
//! ```toml
//! [[icon]]
//! folder = "~/Code/Attache"
//! image = "~/.config/attache-icons/attache.png"
//!
//! [[icon]]
//! folder = "~/dotfiles"
//! emoji = "🛠️"
//!
//! [[icon]]
//! folder = "~/Code/notes"
//! letters = "Nt"
//! colour = "#4f8a5b"
//! ```
//!
//! Nothing here goes looking for an icon. Which picture a project gets is the
//! person's choice (the owner's ruling, 2026-12-03); finding one in a
//! repository is a job for whoever fills the file in, and
//! `docs/project-icons.md` tells them how. A folder with no entry gets the
//! letters a client works out from its name.

use crate::paths;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

/// The kinds of image a client is asked to decode: what the TUI's decoder
/// reads, and what AppKit and Android read too.
const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
/// An icon is drawn a few dozen pixels across; a bigger file is a mistake
/// (a screenshot, an uncompressed master) and would be carried to every
/// client on every read.
const IMAGE_MAX_BYTES: u64 = 1 << 20;

pub fn file() -> PathBuf {
    paths::home().join(".config/attache-icons.toml")
}

/// One `[[icon]]`, checked. `why` is set when the entry cannot be used, and
/// then no kind is: a client skips it, the person reading the list sees why.
#[derive(Debug, PartialEq)]
pub struct Icon {
    pub folder: String,
    pub kind: Option<Kind>,
    pub colour: Option<String>,
    pub why: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    Image(PathBuf),
    Emoji(String),
    Letters(String),
}

fn expand(path: &str) -> Option<PathBuf> {
    if path == "~" {
        Some(paths::home())
    } else if let Some(rest) = path.strip_prefix("~/") {
        Some(paths::home().join(rest))
    } else if path.starts_with('/') {
        Some(PathBuf::from(path))
    } else {
        None
    }
}

fn printable(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

fn is_colour(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn list(text: &str) -> Result<Vec<Icon>, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_owned())?;
    let Some(entries) = table.get("icon") else { return Ok(Vec::new()) };
    let entries = entries.as_array().ok_or("`icon` is not a list of [[icon]] tables")?;
    Ok(entries.iter().map(check).collect())
}

fn check(entry: &toml::Value) -> Icon {
    let text = |key: &str| entry.get(key).and_then(toml::Value::as_str).map(str::to_owned);
    let mut icon = Icon { folder: String::new(), kind: None, colour: None, why: None };
    let fail = |mut icon: Icon, why: &str| {
        icon.kind = None;
        icon.why = Some(why.to_owned());
        icon
    };
    let Some(folder) = text("folder") else { return fail(icon, "no `folder`") };
    let Some(full) = expand(&folder) else { return fail(icon, "`folder` must start with / or ~/") };
    icon.folder = full.to_string_lossy().trim_end_matches('/').to_owned();
    if icon.folder.is_empty() {
        icon.folder = "/".into();
    }
    if let Some(colour) = text("colour").or_else(|| text("color")) {
        if !is_colour(&colour) {
            return fail(icon, "`colour` must be #rrggbb");
        }
        icon.colour = Some(colour.to_lowercase());
    }
    let given: Vec<&str> = ["image", "emoji", "letters"].into_iter().filter(|k| entry.get(*k).is_some()).collect();
    if given.len() > 1 {
        return fail(icon, "give one of `image`, `emoji` or `letters`, not several");
    }
    icon.kind = match given.first().copied() {
        Some("image") => {
            let Some(path) = text("image").and_then(|p| expand(&p)) else {
                return fail(icon, "`image` must be a path starting with / or ~/");
            };
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
                return fail(icon, "`image` must be a PNG, JPEG, GIF or WebP file");
            }
            match fs::metadata(&path) {
                Ok(m) if !m.is_file() => return fail(icon, "`image` is not a file"),
                Ok(m) if m.len() > IMAGE_MAX_BYTES => return fail(icon, "`image` is over 1 MiB"),
                Ok(_) => Some(Kind::Image(path)),
                Err(_) => return fail(icon, "`image` does not exist"),
            }
        }
        Some("emoji") => match text("emoji") {
            Some(e) if !e.trim().is_empty() && e.chars().count() <= 16 && printable(&e) => Some(Kind::Emoji(e.trim().to_owned())),
            _ => return fail(icon, "`emoji` must be a short piece of text"),
        },
        Some("letters") => match text("letters") {
            Some(l) if (1..=2).contains(&l.chars().count()) && printable(&l) && !l.trim().is_empty() => Some(Kind::Letters(l)),
            _ => return fail(icon, "`letters` must be one or two characters"),
        },
        // A colour alone recolours the letters a client works out.
        _ if icon.colour.is_some() => None,
        _ => return fail(icon, "give one of `image`, `emoji`, `letters` or `colour`"),
    };
    icon
}

impl Icon {
    fn to_json(&self, with_data: bool) -> Value {
        let mut o = json!({ "folder": self.folder });
        match &self.kind {
            Some(Kind::Image(path)) => {
                o["image"] = json!(path.to_string_lossy());
                if with_data {
                    match fs::read(path) {
                        Ok(bytes) => o["data"] = json!(crate::mermaid::base64(&bytes)),
                        Err(_) => o["why"] = json!("`image` could not be read"),
                    }
                }
            }
            Some(Kind::Emoji(e)) => o["emoji"] = json!(e),
            Some(Kind::Letters(l)) => o["letters"] = json!(l),
            None => {}
        }
        if let Some(c) = &self.colour {
            o["colour"] = json!(c);
        }
        if let Some(why) = &self.why {
            o["why"] = json!(why);
        }
        o
    }
}

/// `attache-cli icons [--data]`: one line per `[[icon]]`, in the file's
/// order, then `{"icons":N}` so a client can tell a whole answer from one
/// cut short. `--data` carries each image's bytes (base64), for a client
/// that cannot open this host's files.
pub fn run(args: &[String]) -> i32 {
    let with_data = args.iter().any(|a| a == "--data");
    let text = match fs::read_to_string(file()) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!("attache-cli icons: {e}");
            return 1;
        }
    };
    match list(&text) {
        Ok(icons) => {
            for icon in &icons {
                println!("{}", icon.to_json(with_data));
            }
            println!("{}", json!({ "icons": icons.len() }));
            0
        }
        Err(why) => {
            eprintln!("attache-cli icons: {} is not valid TOML: {why}", file().display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_home<T>(f: impl FnOnce(&std::path::Path) -> T) -> T {
        let dir = std::env::temp_dir().join(format!("attache-icons-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("pics")).unwrap();
        paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        let out = f(&dir);
        paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = fs::remove_dir_all(&dir);
        out
    }

    #[test]
    fn each_kind_is_read_and_a_folder_is_expanded() {
        with_home(|home| {
            fs::write(home.join("pics/a.png"), b"\x89PNG").unwrap();
            let icons = list(
                "[[icon]]\nfolder = \"~/Code/A/\"\nimage = \"~/pics/a.png\"\n\n\
                 [[icon]]\nfolder = \"/srv/b\"\nemoji = \" 🎬 \"\n\n\
                 [[icon]]\nfolder = \"~\"\nletters = \"Hm\"\ncolour = \"#A1B2C3\"\n\n\
                 [[icon]]\nfolder = \"~/c\"\ncolor = \"#000000\"\n",
            )
            .unwrap();
            let home_s = home.to_string_lossy().to_string();
            assert_eq!(icons[0].folder, format!("{home_s}/Code/A"));
            assert_eq!(icons[0].kind, Some(Kind::Image(home.join("pics/a.png"))));
            assert_eq!(icons[1].kind, Some(Kind::Emoji("🎬".into())));
            assert_eq!(icons[2].folder, home_s);
            assert_eq!(icons[2].kind, Some(Kind::Letters("Hm".into())));
            assert_eq!(icons[2].colour.as_deref(), Some("#a1b2c3"));
            assert_eq!((icons[3].kind.as_ref(), icons[3].colour.as_deref(), icons[3].why.as_ref()), (None, Some("#000000"), None));
        });
    }

    #[test]
    fn an_entry_that_cannot_be_used_says_why_and_has_no_kind() {
        with_home(|home| {
            fs::write(home.join("pics/a.svg"), b"<svg/>").unwrap();
            fs::write(home.join("pics/big.png"), vec![0u8; (IMAGE_MAX_BYTES + 1) as usize]).unwrap();
            let why = |toml: &str| list(toml).unwrap().remove(0).why.unwrap();
            assert!(why("[[icon]]\nemoji = \"x\"").contains("no `folder`"));
            assert!(why("[[icon]]\nfolder = \"Code\"\nemoji = \"x\"").contains("/ or ~/"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\nimage = \"~/pics/a.svg\"").contains("PNG"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\nimage = \"~/pics/none.png\"").contains("does not exist"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\nimage = \"~/pics/big.png\"").contains("1 MiB"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\nemoji = \"x\"\nletters = \"y\"").contains("not several"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\nletters = \"abc\"").contains("one or two"));
            assert!(why("[[icon]]\nfolder = \"~/a\"\ncolour = \"red\"").contains("#rrggbb"));
            assert!(why("[[icon]]\nfolder = \"~/a\"").contains("give one of"));
            let bad = list("[[icon]]\nfolder = \"~/a\"\nemoji = \"a\\u0007\"").unwrap().remove(0);
            assert_eq!(bad.kind, None);
        });
    }

    #[test]
    fn no_file_and_no_entries_are_an_empty_list() {
        assert_eq!(list("").unwrap(), Vec::new());
        assert!(list("icon = 3").is_err());
    }
}
