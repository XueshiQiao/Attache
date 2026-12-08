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

use unicode_width::UnicodeWidthStr;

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

    /// Only words that can be tag ids get through (attache-cli makes them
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

/// A chip where it is drawn: which line of the chip rows, and its first
/// column counted from the rail's left edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub chip: Chip,
    pub line: usize,
    pub x: u16,
    pub label: String,
}

/// Lay the chips out in lines that fit `width`: All, the host's tags in
/// their own order, Untagged, each with how many windows it would list.
/// None when the host has no tags, so a rail without them looks as it
/// always has.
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

    let (left, right) = (1u16, width.saturating_sub(1));
    let mut placed = Vec::new();
    let (mut line, mut x) = (0usize, left);
    for (chip, name) in chips {
        let n = count(&chip);
        let room = right.saturating_sub(left) as usize;
        let mut label = format!(" {name} {n} ");
        if label.width() > room {
            label = format!(" {} ", crate::rail::truncate_end(&format!("{name} {n}"), room.saturating_sub(2)));
        }
        let w = label.width() as u16;
        if x > left && x + w > right {
            line += 1;
            x = left;
        }
        placed.push(Placed { chip, line, x, label });
        x += w + 1;
    }
    placed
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
    fn chips_wrap_to_the_rail_and_count_windows() {
        let tags = [tag("a", "Daily"), tag("b", "Dev"), tag("c", "持续跟进")];
        let windows = vec![ids(&["a"]), ids(&["b", "c"]), ids(&["b"]), vec![]];
        let placed = layout(&tags, &windows, 24);
        let labels: Vec<(&str, usize, u16)> = placed.iter().map(|p| (p.label.as_str(), p.line, p.x)).collect();
        assert_eq!(
            labels,
            vec![(" All 4 ", 0, 1), (" Daily 1 ", 0, 9), (" Dev 2 ", 1, 1), (" 持续跟进 1 ", 1, 9), (" Untagged 1 ", 2, 1)]
        );
        for p in &placed {
            assert!(p.x + p.label.width() as u16 <= 23, "{p:?} runs past the rail");
        }
        assert!(layout(&[], &windows, 24).is_empty());
    }
}
