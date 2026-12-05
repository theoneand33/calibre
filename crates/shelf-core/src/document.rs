//! A book opened for reading: chapters of text blocks, split into pages that fit a screen.

/// What a book reader plugin produces from a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub chapters: Vec<Chapter>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chapter {
    pub title: String,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(String),
    Paragraph(String),
    Quote(String),
    /// Text whose line breaks matter, such as code or verse.
    Preformatted(String),
}

impl Block {
    pub fn text(&self) -> &str {
        match self {
            Block::Heading(t) | Block::Paragraph(t) | Block::Quote(t) | Block::Preformatted(t) => t,
        }
    }
}

/// A run of blocks in one chapter shown together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub chapter: usize,
    /// Block range `start..end` within the chapter.
    pub start: usize,
    pub end: usize,
}

impl Document {
    /// Split every chapter into pages of about `chars` characters. A page always holds at least
    /// one block, and a chapter always starts a page.
    pub fn pages(&self, chars: usize) -> Vec<Page> {
        let mut pages = Vec::new();
        for (c, chapter) in self.chapters.iter().enumerate() {
            let mut start = 0;
            let mut used = 0;
            for (i, block) in chapter.blocks.iter().enumerate() {
                let len = block.text().chars().count();
                if i > start && used + len > chars {
                    pages.push(Page { chapter: c, start, end: i });
                    start = i;
                    used = 0;
                }
                used += len;
            }
            if start < chapter.blocks.len() {
                pages.push(Page { chapter: c, start, end: chapter.blocks.len() });
            }
        }
        pages
    }

    /// Where `page` starts, stable across page sizes: `chapter:block`.
    pub fn position(page: &Page) -> String {
        format!("{}:{}", page.chapter, page.start)
    }

    /// The page holding `position`, falling back to the page nearest `percent`.
    pub fn find_page(pages: &[Page], position: &str, percent: f64, doc: &Document) -> usize {
        let parsed = position.split_once(':').and_then(|(c, b)| Some((c.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
        if let Some((c, b)) = parsed
            && let Some(i) = pages.iter().position(|p| p.chapter == c && p.start <= b && b < p.end)
        {
            return i;
        }
        let total = doc.total_chars().max(1) as f64;
        let target = percent.clamp(0.0, 100.0) / 100.0 * total;
        pages.iter().rposition(|p| doc.chars_before(p) as f64 <= target).unwrap_or(0)
    }

    /// How far into the book `page` ends, 0 to 100.
    pub fn percent(&self, page: &Page) -> f64 {
        let total = self.total_chars();
        if total == 0 {
            return 100.0;
        }
        let shown: usize = self.chapters[page.chapter].blocks[page.start..page.end].iter().map(|b| b.text().chars().count()).sum();
        (self.chars_before(page) + shown) as f64 * 100.0 / total as f64
    }

    fn total_chars(&self) -> usize {
        self.chapters.iter().flat_map(|c| &c.blocks).map(|b| b.text().chars().count()).sum()
    }

    fn chars_before(&self, page: &Page) -> usize {
        let earlier: usize =
            self.chapters[..page.chapter].iter().flat_map(|c| &c.blocks).map(|b| b.text().chars().count()).sum();
        earlier + self.chapters[page.chapter].blocks[..page.start].iter().map(|b| b.text().chars().count()).sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let para = |n: usize| Block::Paragraph("x".repeat(n));
        Document {
            chapters: vec![
                Chapter { title: "One".into(), blocks: vec![para(40), para(40), para(40)] },
                Chapter { title: "Two".into(), blocks: vec![para(80)] },
            ],
        }
    }

    #[test]
    fn pages_fill_up_to_the_budget_and_break_at_chapters() {
        let d = doc();
        let pages = d.pages(90);
        assert_eq!(
            pages,
            [
                Page { chapter: 0, start: 0, end: 2 },
                Page { chapter: 0, start: 2, end: 3 },
                Page { chapter: 1, start: 0, end: 1 }
            ]
        );
        assert_eq!(d.percent(&pages[0]), 40.0);
        assert_eq!(d.percent(&pages[2]), 100.0);
    }

    #[test]
    fn positions_survive_a_new_page_size_and_percent_is_the_fallback() {
        let d = doc();
        let small = d.pages(40);
        let pos = Document::position(&small[2]);
        assert_eq!(pos, "0:2");
        let big = d.pages(90);
        assert_eq!(Document::find_page(&big, &pos, 0.0, &d), 1);
        assert_eq!(Document::find_page(&big, "", 75.0, &d), 2);
        assert_eq!(Document::find_page(&big, "", 0.0, &d), 0);
    }
}
