//! What was opened from Search, the last first: shown while nothing is typed.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::pages;
use super::{Found, Target};
use crate::kept;
use crate::log;

pub const MOST: usize = 10;
pub const MOST_PINNED: usize = 20;

/// Stored format on disk (keeps backward compatibility with plain `Vec<Entry>`).
#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    pinned: Vec<Entry>,
    #[serde(default)]
    recent: Vec<Entry>,
}

/// A result as it is in the file.
#[derive(Serialize, Deserialize)]
struct Entry {
    kind: Kind,
    name: String,
    detail: String,
    /// The app's id, the page's address, the path or the words.
    what: String,
}

#[derive(Serialize, Deserialize)]
enum Kind {
    App,
    Page,
    File,
    Web,
}

impl Entry {
    /// None: an answer or a window, which are not kept.
    fn of(f: &Found) -> Option<Entry> {
        let (kind, what) = match &f.target {
            Target::App(id) => (Kind::App, id.as_str()),
            Target::Page(address) => (Kind::Page, *address),
            Target::File(path) => (Kind::File, path.as_str()),
            Target::Web(words) => (Kind::Web, words.as_str()),
            Target::Answer(_) | Target::Window(_) => return None,
        };
        Some(Entry { kind, name: f.name.clone(), detail: f.detail.clone(), what: what.into() })
    }

    /// None: a settings page this version doesn't have.
    fn found(self) -> Option<Found> {
        let target = match self.kind {
            Kind::App => Target::App(self.what),
            Kind::Page => Target::Page(pages::at(&self.what)?.address),
            Kind::File => Target::File(self.what),
            Kind::Web => Target::Web(self.what),
        };
        Some(Found { name: self.name, detail: self.detail, target })
    }
}

/// `list` with `f` as its first.
fn with(list: &[Found], f: &Found) -> Vec<Found> {
    let name = match &f.target {
        Target::Web(words) => words.clone(),
        _ => f.name.clone(),
    };
    let first = Found { name, ..f.clone() };
    std::iter::once(first).chain(list.iter().filter(|o| o.target != f.target).cloned()).take(MOST).collect()
}

#[derive(Default)]
pub struct Recent {
    pinned: Vec<Found>,
    list: Vec<Found>,
    /// Where it is kept.
    file: Option<PathBuf>,
}

impl Recent {
    /// A missing or unreadable file is an empty list.
    pub fn load(file: PathBuf) -> Recent {
        let (pinned, list) = kept::read(&file)
            .ok()
            .and_then(|b| {
                if let Ok(s) = serde_json::from_slice::<Store>(&b) {
                    Some((
                        s.pinned.into_iter().filter_map(Entry::found).take(MOST_PINNED).collect(),
                        s.recent.into_iter().filter_map(Entry::found).take(MOST).collect(),
                    ))
                } else if let Ok(v) = serde_json::from_slice::<Vec<Entry>>(&b) {
                    Some((Vec::new(), v.into_iter().filter_map(Entry::found).take(MOST).collect()))
                } else {
                    None
                }
            })
            .unwrap_or_default();
        Recent { pinned, list, file: Some(file) }
    }

    pub fn is_loaded(&self) -> bool {
        self.file.is_some()
    }

    pub fn pinned(&self) -> &[Found] {
        &self.pinned
    }

    pub fn is_pinned(&self, t: &Target) -> bool {
        self.pinned.iter().any(|f| f.target == *t)
    }

    pub fn list(&self) -> &[Found] {
        &self.list
    }

    /// Recent items excluding already-pinned ones, so they don't show twice.
    pub fn unpinned_list(&self) -> Vec<Found> {
        self.list.iter().filter(|f| !self.is_pinned(&f.target)).cloned().collect()
    }

    pub fn add(&mut self, f: &Found) {
        if matches!(f.target, Target::Answer(_) | Target::Window(_)) {
            return;
        }
        self.list = with(&self.list, f);
        self.persist();
    }

    pub fn toggle_pin(&mut self, f: &Found) {
        if matches!(f.target, Target::Answer(_) | Target::Window(_)) {
            return;
        }
        if let Some(pos) = self.pinned.iter().position(|p| p.target == f.target) {
            self.pinned.remove(pos);
        } else if self.pinned.len() < MOST_PINNED {
            let name = match &f.target {
                Target::Web(words) => words.clone(),
                _ => f.name.clone(),
            };
            self.pinned.push(Found { name, ..f.clone() });
        }
        self.persist();
    }

    pub fn unpin(&mut self, t: &Target) {
        self.pinned.retain(|f| f.target != *t);
        self.persist();
    }

    pub fn move_pin(&mut self, from: usize, to: usize) {
        if from < self.pinned.len() && to < self.pinned.len() && from != to {
            let item = self.pinned.remove(from);
            self.pinned.insert(to, item);
            self.persist();
        }
    }

    pub fn forget(&mut self, t: &Target) {
        self.list.retain(|f| f.target != *t);
        self.persist();
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.persist();
    }

    fn persist(&self) {
        let Some(file) = &self.file else { return };
        if let Err(e) = save(&self.pinned, &self.list, file) {
            log::debug(&format!("keeping what was searched failed: {e}"));
        }
    }
}

fn save(pinned: &[Found], list: &[Found], file: &Path) -> io::Result<()> {
    let store = Store {
        pinned: pinned.iter().filter_map(Entry::of).collect(),
        recent: list.iter().filter_map(Entry::of).collect(),
    };
    let json = serde_json::to_vec(&store).map_err(io::Error::other)?;
    kept::write(file, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(n: usize) -> Found {
        Found { name: format!("App {n}"), detail: "App".into(), target: Target::App(format!("id{n}")) }
    }

    #[test]
    fn the_last_opened_is_first_once_and_ten_are_kept() {
        let mut r = Recent::default();
        for n in (0..14).chain([9]) {
            r.add(&app(n));
        }
        assert_eq!(r.list().len(), MOST);
        assert_eq!(r.list()[..3], [app(9), app(13), app(12)]);
        assert_eq!(r.list().iter().filter(|f| **f == app(9)).count(), 1);
    }

    #[test]
    fn a_web_search_is_listed_by_its_words() {
        let mut r = Recent::default();
        r.add(&Found { name: "Search the web for “tea”".into(), detail: String::new(), target: Target::Web("tea".into()) });
        assert_eq!(r.list()[0].name, "tea");
    }

    #[test]
    fn it_is_still_there_after_a_restart_until_cleared() {
        let dir = std::env::temp_dir().join(format!("np-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("search.json");
        let mut r = Recent::load(file.clone());
        let page = Found { name: "Display".into(), detail: "Settings".into(), target: Target::Page("ms-settings:display") };
        let doc = Found { name: "চা.txt".into(), detail: "D:\\a".into(), target: Target::File("D:\\a\\চা.txt".into()) };
        for f in [&page, &doc, &app(1)] {
            r.add(f);
        }
        assert_eq!(Recent::load(file.clone()).list(), [app(1), doc.clone(), page.clone()]);
        r.forget(&doc.target);
        assert_eq!(Recent::load(file.clone()).list(), [app(1), page]);
        r.clear();
        assert!(Recent::load(file.clone()).list().is_empty());
        std::fs::write(&file, "{").unwrap();
        assert!(Recent::load(file).list().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
