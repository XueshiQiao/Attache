//! Which windows the rail lists, by their tags: a row of chips under the
//! title — All, one per tag, Untagged — and the rule for clicking them
//! (the owner's, 2026-12-08). All clears the others; a tag clears All and
//! adds to or takes from the tags picked; taking the last one away is All
//! again. Several tags show a window carrying any of them — the owner
//! chose the union, since several tags picked reads as "these groups
//! together". Untagged stands alone, like All: beside a tag it could only
//! ever mean "a window with no tags and also that tag".
//!
//! Which chips are lit is this program's own state, like a folded session
//! (`HostState::collapsed`): tmux has no opinion about it, and a restart
//! carries it (`restart::Carried::tag_filter`).

use std::collections::BTreeSet;


use crate::host::Tag;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TagFilter {
    #[default]
    All,
    Untagged,
    /// Never empty: an empty set is `All`.
    Tags(BTreeSet<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Chip {
    All,
    Untagged,
    Tag(String),
}

impl TagFilter {
    pub fn toggle(&mut self, chip: &Chip) {
        *self = match chip {
            Chip::All => TagFilter::All,
            Chip::Untagged if *self == TagFilter::Untagged => TagFilter::All,
            Chip::Untagged => TagFilter::Untagged,
            Chip::Tag(id) => {
                let mut picked = match std::mem::take(self) {
                    TagFilter::Tags(set) => set,
                    _ => BTreeSet::new(),
                };
                if !picked.remove(id) {
                    picked.insert(id.clone());
                }
                if picked.is_empty() { TagFilter::All } else { TagFilter::Tags(picked) }
            }
        };
    }

    /// Whether a window carrying `tags` is listed.
    pub fn shows(&self, tags: &[String]) -> bool {
        match self {
            TagFilter::All => true,
            TagFilter::Untagged => tags.is_empty(),
            TagFilter::Tags(picked) => tags.iter().any(|t| picked.contains(t)),
        }
    }

    pub fn is_lit(&self, chip: &Chip) -> bool {
        match (self, chip) {
            (TagFilter::All, Chip::All) | (TagFilter::Untagged, Chip::Untagged) => true,
            (TagFilter::Tags(picked), Chip::Tag(id)) => picked.contains(id),
            _ => false,
        }
    }

    /// Forget tags the host no longer has, so a removed tag cannot leave
    /// the rail filtered by a chip that is no longer drawn.
    pub fn keep_known(&mut self, tags: &[Tag]) {
        if let TagFilter::Tags(picked) = self {
            picked.retain(|id| tags.iter().any(|t| &t.id == id));
            if picked.is_empty() {
                *self = TagFilter::All;
            }
        }
    }

    /// One word list for `restart::Carried`: `all`, `untagged`, or the ids.
    pub fn encode(&self) -> String {
        match self {
            TagFilter::All => "all".into(),
            TagFilter::Untagged => "untagged".into(),
            TagFilter::Tags(picked) => picked.iter().cloned().collect::<Vec<_>>().join(" "),
        }
    }

    /// Only words that can be tag ids get through (attache-host makes them
    /// from hex digits); anything else reads as All.
    pub fn decode(words: &str) -> TagFilter {
        let words: Vec<&str> = words.split(' ').filter(|w| !w.is_empty()).collect();
        match words.as_slice() {
            ["untagged"] => TagFilter::Untagged,
            _ => {
                let ids: BTreeSet<String> = words
                    .iter()
                    .filter(|w| **w != "all" && w.len() <= 64 && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                    .map(|w| w.to_string())
                    .collect();
                if ids.is_empty() { TagFilter::All } else { TagFilter::Tags(ids) }
            }
        }
    }
}

/// A chip where it is drawn: which line of the chip rows, its first
/// column counted from the rail's left edge, and how wide it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub chip: Chip,
    pub line: usize,
    pub x: u16,
    pub width: u16,
    pub name: String,
    /// How many windows the chip would list on its own.
    pub count: usize,
}

/// Lay the chips out as a list in two columns, like Finder's tags (the
/// owner's pick of the styles shown, 2026-12-08): All, the host's tags in
/// their own order, Untagged, each with how many windows it would list.
/// A rail too narrow for two readable columns gets one. None when the host
/// has no tags, so a rail without them looks as it always has.
pub fn layout(tags: &[Tag], windows: &[Vec<String>], width: u16) -> Vec<Placed> {
    if tags.is_empty() {
        return Vec::new();
    }
    let count = |chip: &Chip| {
        let mut f = TagFilter::All;
        f.toggle(chip);
        windows.iter().filter(|w| f.shows(w)).count()
    };
    let mut chips = vec![(Chip::All, "All".to_string())];
    chips.extend(tags.iter().map(|t| (Chip::Tag(t.id.clone()), t.name.clone())));
    chips.push((Chip::Untagged, "Untagged".to_string()));

    // A column of each line from the rail's second cell to one short of its
    // edge; a column's last cell stays blank, the gap to the next.
    let inner = width.saturating_sub(2);
    let columns: u16 = if inner >= 24 { 2 } else { 1 };
    let column = inner / columns;
    chips
        .into_iter()
        .enumerate()
        .map(|(i, (chip, name))| {
            let count = count(&chip);
            let at = i as u16 % columns;
            Placed { chip, line: i / columns as usize, x: 1 + at * column, width: column.saturating_sub(1), name, count }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(id: &str, name: &str) -> Tag {
        Tag { id: id.into(), name: name.into(), color: "blue".into() }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn clicking_follows_the_owners_rule() {
        let mut f = TagFilter::All;
        f.toggle(&Chip::Tag("dev".into()));
        assert_eq!(f, TagFilter::Tags(["dev".to_string()].into()));
        f.toggle(&Chip::Tag("video".into()));
        assert!(f.is_lit(&Chip::Tag("dev".into())) && f.is_lit(&Chip::Tag("video".into())));
        assert!(!f.is_lit(&Chip::All));
        // All clears every tag.
        f.toggle(&Chip::All);
        assert_eq!(f, TagFilter::All);
        // Taking the last tag away is All again.
        f.toggle(&Chip::Tag("dev".into()));
        f.toggle(&Chip::Tag("dev".into()));
        assert_eq!(f, TagFilter::All);
        // Untagged stands alone, and a tag after it replaces it.
        f.toggle(&Chip::Tag("dev".into()));
        f.toggle(&Chip::Untagged);
        assert_eq!(f, TagFilter::Untagged);
        f.toggle(&Chip::Untagged);
        assert_eq!(f, TagFilter::All);
        f.toggle(&Chip::Untagged);
        f.toggle(&Chip::Tag("dev".into()));
        assert_eq!(f, TagFilter::Tags(["dev".to_string()].into()));
    }

    #[test]
    fn several_tags_show_the_union() {
        let mut f = TagFilter::All;
        f.toggle(&Chip::Tag("dev".into()));
        f.toggle(&Chip::Tag("video".into()));
        assert!(f.shows(&ids(&["dev"])));
        assert!(f.shows(&ids(&["video", "keep"])));
        assert!(!f.shows(&ids(&["keep"])));
        assert!(!f.shows(&[]));
        assert!(TagFilter::Untagged.shows(&[]));
        assert!(!TagFilter::Untagged.shows(&ids(&["dev"])));
    }

    #[test]
    fn a_removed_tag_does_not_keep_filtering() {
        let mut f = TagFilter::Tags(["gone".to_string()].into());
        f.keep_known(&[tag("dev", "Dev")]);
        assert_eq!(f, TagFilter::All);
    }

    #[test]
    fn carried_text_round_trips_and_refuses_odd_words() {
        for f in [TagFilter::All, TagFilter::Untagged, TagFilter::Tags(["74759900".to_string(), "cc6b1a1f".to_string()].into())] {
            assert_eq!(TagFilter::decode(&f.encode()), f);
        }
        assert_eq!(TagFilter::decode("$(rm) ;x"), TagFilter::All);
    }

    #[test]
    fn chips_are_a_two_column_list_that_counts_windows() {
        let tags = [tag("a", "Daily"), tag("b", "Dev"), tag("c", "持续跟进")];
        let windows = vec![ids(&["a"]), ids(&["b", "c"]), ids(&["b"]), vec![]];
        let placed = layout(&tags, &windows, 34);
        let cells: Vec<(&str, usize, usize, u16, u16)> =
            placed.iter().map(|p| (p.name.as_str(), p.count, p.line, p.x, p.width)).collect();
        assert_eq!(
            cells,
            vec![
                ("All", 4, 0, 1, 15),
                ("Daily", 1, 0, 17, 15),
                ("Dev", 2, 1, 1, 15),
                ("持续跟进", 1, 1, 17, 15),
                ("Untagged", 1, 2, 1, 15),
            ]
        );
        for p in &placed {
            assert!(p.x + p.width <= 33, "{p:?} runs past the rail");
        }
        // Too narrow for two: one column, every chip a line of its own.
        let narrow = layout(&tags, &windows, 20);
        assert!(narrow.iter().enumerate().all(|(i, p)| p.line == i && p.x == 1 && p.width == 17));
        assert!(layout(&[], &windows, 24).is_empty());
    }
}
