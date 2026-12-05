//! The search language: whitespace-separated terms that must all match.
//!
//! - `dune` matches title, authors, tags, series or publisher.
//! - `"left hand"` keeps spaces inside one term.
//! - `author:le guin`-style fields: `title`, `author`, `tag`, `series`, `publisher`, `format`,
//!   `language`, `isbn`. `field:=value` matches the whole value instead of a substring.
//! - `-term` excludes matches.
//!
//! Matching ignores case.

use crate::library::Book;
use crate::metadata::{author_sort, title_sort};

/// Orders for book lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Title,
    Author,
    /// Newest first.
    Added,
}

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Title, Sort::Author, Sort::Added];

    pub fn name(self) -> &'static str {
        match self {
            Sort::Title => "title",
            Sort::Author => "author",
            Sort::Added => "added",
        }
    }

    pub fn parse(name: &str) -> Option<Sort> {
        Sort::ALL.into_iter().find(|s| s.name() == name)
    }

    pub fn apply(self, books: &mut [Book]) {
        match self {
            Sort::Title => books.sort_by_cached_key(|b| title_sort(&b.meta.title)),
            Sort::Author => books.sort_by_cached_key(|b| {
                (b.meta.authors.first().map(|a| author_sort(a)).unwrap_or_default(), title_sort(&b.meta.title))
            }),
            Sort::Added => books.sort_by_key(|b| std::cmp::Reverse((b.added, b.id))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Any,
    Title,
    Author,
    Tag,
    Series,
    Publisher,
    Format,
    Language,
    Isbn,
}

#[derive(Clone, Debug, PartialEq)]
struct Term {
    field: Field,
    value: String,
    exact: bool,
    negate: bool,
}

/// A parsed search. The empty query matches every book.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    terms: Vec<Term>,
}

impl Query {
    pub fn parse(input: &str) -> Query {
        Query { terms: tokens(input).into_iter().filter_map(term).collect() }
    }

    pub fn matches(&self, book: &Book) -> bool {
        self.terms.iter().all(|t| t.matches(book) != t.negate)
    }
}

/// Split on whitespace outside double quotes; quotes are dropped.
fn tokens(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn term(token: String) -> Option<Term> {
    let (negate, rest) = match token.strip_prefix('-') {
        Some(r) if !r.is_empty() => (true, r),
        _ => (false, token.as_str()),
    };
    let (field, value) = match rest.split_once(':') {
        Some((name, value)) => match field_named(name) {
            Some(f) => (f, value),
            None => (Field::Any, rest),
        },
        None => (Field::Any, rest),
    };
    let (exact, value) = match value.strip_prefix('=') {
        Some(v) => (true, v),
        None => (false, value),
    };
    if value.is_empty() {
        return None;
    }
    Some(Term { field, value: value.to_lowercase(), exact, negate })
}

fn field_named(name: &str) -> Option<Field> {
    Some(match name.to_lowercase().as_str() {
        "title" => Field::Title,
        "author" | "authors" => Field::Author,
        "tag" | "tags" => Field::Tag,
        "series" => Field::Series,
        "publisher" => Field::Publisher,
        "format" | "formats" => Field::Format,
        "language" | "lang" => Field::Language,
        "isbn" => Field::Isbn,
        _ => return None,
    })
}

impl Term {
    fn matches(&self, b: &Book) -> bool {
        let m = &b.meta;
        let one = |s: &str| {
            let s = s.to_lowercase();
            if self.exact { s == self.value } else { s.contains(&self.value) }
        };
        let any = |v: &[String]| v.iter().any(|s| one(s));
        match self.field {
            Field::Title => one(&m.title),
            Field::Author => any(&m.authors),
            Field::Tag => any(&m.tags),
            Field::Series => m.series.as_deref().is_some_and(one),
            Field::Publisher => one(&m.publisher),
            Field::Format => b.formats.iter().any(|f| one(&f.ext)),
            Field::Language => one(&m.language),
            Field::Isbn => one(&m.isbn),
            Field::Any => {
                one(&m.title)
                    || any(&m.authors)
                    || any(&m.tags)
                    || m.series.as_deref().is_some_and(one)
                    || one(&m.publisher)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Format;
    use crate::metadata::Metadata;

    fn book(title: &str, author: &str, tags: &[&str], ext: &str) -> Book {
        Book {
            id: 1,
            meta: Metadata {
                title: title.into(),
                authors: vec![author.into()],
                tags: tags.iter().map(|t| t.to_string()).collect(),
                ..Metadata::default()
            },
            added: 0,
            formats: vec![Format { ext: ext.into(), file: String::new(), size: 0 }],
            reading: None,
        }
    }

    #[test]
    fn free_text_field_exact_and_negation() {
        let b = book("The Left Hand of Darkness", "Ursula K. Le Guin", &["Science Fiction"], "epub");
        let yes = |q: &str| assert!(Query::parse(q).matches(&b), "{q} should match");
        let no = |q: &str| assert!(!Query::parse(q).matches(&b), "{q} should not match");
        yes("");
        yes("darkness");
        yes("\"left hand\" guin");
        yes("author:ursula");
        yes("tag:=\"science fiction\"");
        yes("format:epub -format:pdf");
        no("tag:=science");
        no("-darkness");
        no("author:tolkien");
        no("left hand tolkien");
        no("unknown:hand"); // an unknown field name is part of the free-text term
    }

    #[test]
    fn sorts_by_title_ignoring_articles_and_by_author_surname() {
        let mut books = vec![book("The Zebra", "Al Bee", &[], "epub"), book("Apple", "Cy Ash", &[], "epub")];
        books[1].added = 5;
        Sort::Title.apply(&mut books);
        assert_eq!(books[0].meta.title, "Apple");
        Sort::Author.apply(&mut books);
        assert_eq!(books[0].meta.title, "Apple", "Ash before Bee");
        Sort::Added.apply(&mut books);
        assert_eq!(books[0].meta.title, "Apple");
        assert_eq!(Sort::parse("author"), Some(Sort::Author));
    }
}
