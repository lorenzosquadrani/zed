use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Clone, Debug)]
pub struct Character {
    pub value: char,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, Default)]
pub struct PageText {
    pub characters: Vec<Character>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub page: usize,
    pub character: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub page: usize,
    pub characters: Range<usize>,
}

impl PageText {
    pub fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        self.characters
            .iter()
            .enumerate()
            .filter(|(_, character)| !character.value.is_control())
            .min_by(|(_, first), (_, second)| {
                let distance = |bounds: Bounds| {
                    let horizontal = (bounds.left - x).max(0.0).max(x - bounds.right);
                    let vertical = (bounds.top - y).max(0.0).max(y - bounds.bottom);
                    horizontal * horizontal + vertical * vertical
                };
                distance(first.bounds).total_cmp(&distance(second.bounds))
            })
            .map(|(index, _)| index)
    }
}

pub fn search(pages: &[PageText], query: &str) -> Vec<SearchMatch> {
    let query = query.to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for (page, text) in pages.iter().enumerate() {
        let mut folded = String::new();
        let mut indices = Vec::new();
        for (index, character) in text.characters.iter().enumerate() {
            for character in character.value.to_lowercase() {
                indices.extend(std::iter::repeat_n(index, character.len_utf8()));
                folded.push(character);
            }
        }
        for (start, matched) in folded.match_indices(&query) {
            if let (Some(first), Some(last)) =
                (indices.get(start), indices.get(start + matched.len() - 1))
            {
                matches.push(SearchMatch {
                    page,
                    characters: *first..last + 1,
                });
            }
        }
    }
    matches
}

pub fn selection_range(
    page: usize,
    length: usize,
    first: Position,
    last: Position,
) -> Range<usize> {
    let (first, last) = (first.min(last), first.max(last));
    if page < first.page || page > last.page {
        return 0..0;
    }
    let start = if page == first.page {
        first.character.min(length)
    } else {
        0
    };
    let end = if page == last.page {
        last.character.saturating_add(1).min(length)
    } else {
        length
    };
    start..end
}

pub fn selected_text(pages: &[PageText], first: Position, last: Position) -> String {
    let (first, last) = (first.min(last), first.max(last));
    pages
        .iter()
        .enumerate()
        .filter(|(page, _)| *page >= first.page && *page <= last.page)
        .map(|(page, text)| {
            text.characters
                .get(selection_range(page, text.characters.len(), first, last))
                .unwrap_or_default()
                .iter()
                .map(|character| character.value)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(value: &str) -> PageText {
        PageText {
            characters: value
                .chars()
                .enumerate()
                .map(|(index, value)| Character {
                    value,
                    bounds: Bounds {
                        left: index as f32 * 10.0,
                        top: 0.0,
                        right: (index + 1) as f32 * 10.0,
                        bottom: 12.0,
                    },
                })
                .collect(),
        }
    }

    #[test]
    fn unicode_search_preserves_character_indices() {
        let pages = vec![page("é İ PDF pdf"), page("")];
        assert_eq!(
            search(&pages, "PDF"),
            vec![
                SearchMatch {
                    page: 0,
                    characters: 4..7
                },
                SearchMatch {
                    page: 0,
                    characters: 8..11
                }
            ]
        );
        assert_eq!(search(&pages, "İ")[0].characters, 2..3);
        assert!(search(&pages, "").is_empty());
        assert!(search(&pages, "absent").is_empty());
    }

    #[test]
    fn copies_reversed_selection_across_empty_pages() {
        let pages = vec![page("héllo"), page(""), page("world")];
        let first = Position {
            page: 0,
            character: 1,
        };
        let last = Position {
            page: 2,
            character: 2,
        };
        assert_eq!(selected_text(&pages, last, first), "éllo\n\nwor");
        assert_eq!(selected_text(&pages, first, first), "é");
    }

    #[test]
    fn hit_testing_ignores_line_breaks_and_handles_blank_pages() {
        assert_eq!(page("ab\n").nearest(19.0, 5.0), Some(1));
        assert_eq!(page("").nearest(0.0, 0.0), None);
    }
}
