//! Book metadata as read from files and stored in the library.

use std::path::Path;

use serde::Serialize;

/// Descriptive metadata for one book. Empty strings and vectors mean "unknown".
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Metadata {
    pub title: String,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    /// Position in the series; 1 when unknown.
    pub series_index: f64,
    pub publisher: String,
    pub language: String,
    pub isbn: String,
    pub description: String,
    /// Publication date as written by the source, usually `YYYY` or `YYYY-MM-DD`.
    pub pubdate: String,
}

impl Default for Metadata {
    fn default() -> Metadata {
        Metadata {
            title: String::new(),
            authors: Vec::new(),
            tags: Vec::new(),
            series: None,
            series_index: 1.0,
            publisher: String::new(),
            language: String::new(),
            isbn: String::new(),
            description: String::new(),
            pubdate: String::new(),
        }
    }
}

impl Metadata {
    /// Metadata guessed from a file name: `Title - Author.ext` or just `Title.ext`.
    pub fn from_file_name(path: &Path) -> Metadata {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = stem.replace('_', " ");
        let (title, authors) = match stem.split_once(" - ") {
            Some((t, a)) => (t.trim().to_string(), split_names(a)),
            None => (stem.trim().to_string(), Vec::new()),
        };
        Metadata { title, authors, ..Metadata::default() }
    }

    /// Fill every unknown field of `self` from `other`, keeping what `self` already has.
    pub fn fill_from(&mut self, other: Metadata) {
        fn take(dst: &mut String, src: String) {
            if dst.trim().is_empty() {
                *dst = src;
            }
        }
        take(&mut self.title, other.title);
        take(&mut self.publisher, other.publisher);
        take(&mut self.language, other.language);
        take(&mut self.isbn, other.isbn);
        take(&mut self.description, other.description);
        take(&mut self.pubdate, other.pubdate);
        if self.authors.is_empty() {
            self.authors = other.authors;
        }
        if self.tags.is_empty() {
            self.tags = other.tags;
        }
        if self.series.is_none() {
            self.series = other.series;
            self.series_index = other.series_index;
        }
    }
}

/// Split a list of names written as `A & B`, `A; B` or `A and B`.
pub fn split_names(s: &str) -> Vec<String> {
    s.replace(" and ", "&")
        .split(['&', ';'])
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Split a comma-separated tag list.
pub fn split_tags(s: &str) -> Vec<String> {
    s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

/// The key a title sorts by: lowercase, leading English article moved out of the way.
pub fn title_sort(title: &str) -> String {
    let lower = title.trim().to_lowercase();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = lower.strip_prefix(article) {
            return rest.to_string();
        }
    }
    lower
}

/// The key an author sorts by: `Last, First` lowercased.
pub fn author_sort(author: &str) -> String {
    let author = author.trim();
    if author.contains(',') {
        return author.to_lowercase();
    }
    match author.rsplit_once(' ') {
        Some((first, last)) => format!("{}, {}", last, first).to_lowercase(),
        None => author.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_with_author() {
        let m = Metadata::from_file_name(Path::new("/x/The_Hobbit - J. R. R. Tolkien.epub"));
        assert_eq!(m.title, "The Hobbit");
        assert_eq!(m.authors, vec!["J. R. R. Tolkien"]);
    }

    #[test]
    fn names_and_sorting() {
        assert_eq!(split_names("Ann Lee & Bo Ek; Cy"), vec!["Ann Lee", "Bo Ek", "Cy"]);
        assert_eq!(title_sort("The Hobbit"), "hobbit");
        assert_eq!(author_sort("Ursula K. Le Guin"), "guin, ursula k. le");
        assert_eq!(author_sort("Orwell, George"), "orwell, george");
    }

    #[test]
    fn fill_keeps_known_fields() {
        let mut a = Metadata { title: "Kept".into(), ..Metadata::default() };
        a.fill_from(Metadata { title: "Lost".into(), publisher: "P".into(), ..Metadata::default() });
        assert_eq!((a.title.as_str(), a.publisher.as_str()), ("Kept", "P"));
    }
}
