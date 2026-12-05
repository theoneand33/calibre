//! Turning (X)HTML into plain text or reading blocks, and XML text escaping, shared by the plugins.

use shelf_core::document::Block;

/// A piece of HTML as the tolerant tokenizer sees it.
enum Token<'a> {
    /// Text with entities still encoded.
    Text(&'a str),
    Open(String),
    Close(String),
}

/// Walk `html`, skipping comments, `<head>`, scripts and styles. Tolerates broken markup,
/// since ebook HTML often is.
fn tokens(html: &str, mut f: impl FnMut(Token)) {
    let mut rest = html;
    let mut skip_until: Option<String> = None;
    while let Some(lt) = rest.find('<') {
        if skip_until.is_none() && lt > 0 {
            f(Token::Text(&rest[..lt]));
        }
        let after = &rest[lt + 1..];
        // Comments may contain `>`.
        if let Some(body) = after.strip_prefix("!--") {
            rest = body.find("-->").map_or("", |end| &body[end + 3..]);
            continue;
        }
        let Some(gt) = after.find('>') else { return };
        let tag = &after[..gt];
        rest = &after[gt + 1..];
        let closing = tag.starts_with('/');
        let name: String =
            tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if let Some(until) = &skip_until {
            if closing && name == *until {
                skip_until = None;
            }
            continue;
        }
        let self_closing = tag.ends_with('/');
        if matches!(name.as_str(), "head" | "script" | "style") && !closing && !self_closing {
            skip_until = Some(name);
        } else if closing {
            f(Token::Close(name));
        } else {
            f(Token::Open(name.clone()));
            if self_closing {
                f(Token::Close(name));
            }
        }
    }
    if skip_until.is_none() && !rest.is_empty() {
        f(Token::Text(rest));
    }
}

fn is_block(name: &str) -> bool {
    is_heading(name)
        || matches!(name, "p" | "div" | "li" | "tr" | "blockquote" | "section" | "hr" | "pre" | "table" | "ul" | "ol")
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Plain text from HTML: tags dropped, block elements become paragraph breaks, entities decoded.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    tokens(html, |t| match t {
        Token::Text(s) => out.push_str(&inline_text(s)),
        Token::Open(n) if n == "br" => out.push('\n'),
        Token::Open(n) | Token::Close(n) if is_block(&n) => out.push_str("\n\n"),
        _ => {}
    });
    tidy(&out)
}

/// Reading blocks from HTML: headings, paragraphs, block quotes and preformatted text.
pub fn html_to_blocks(html: &str) -> Vec<Block> {
    let mut b = Blocks::default();
    tokens(html, |t| match t {
        Token::Text(s) if b.pre > 0 => b.text.push_str(&decode_entities(s)),
        Token::Text(s) => b.text.push_str(&inline_text(s)),
        Token::Open(n) if n == "br" => b.text.push('\n'),
        Token::Open(n) if is_block(&n) => {
            b.flush();
            b.nest(&n, 1);
        }
        Token::Close(n) if is_block(&n) => {
            b.flush();
            b.nest(&n, -1);
        }
        _ => {}
    });
    b.flush();
    b.blocks
}

#[derive(Default)]
struct Blocks {
    blocks: Vec<Block>,
    text: String,
    /// How many of each kind of element are open around the text.
    quote: isize,
    pre: isize,
    heading: isize,
}

impl Blocks {
    fn nest(&mut self, name: &str, by: isize) {
        let depth = match name {
            "blockquote" => &mut self.quote,
            "pre" => &mut self.pre,
            h if is_heading(h) => &mut self.heading,
            _ => return,
        };
        *depth = (*depth + by).max(0);
    }

    fn flush(&mut self) {
        let raw = std::mem::take(&mut self.text);
        let text = if self.pre > 0 {
            raw.trim_matches('\n').trim_end().to_string()
        } else {
            let lines: Vec<String> = raw.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
            lines.join("\n").trim().to_string()
        };
        if text.is_empty() {
            return;
        }
        self.blocks.push(if self.heading > 0 {
            Block::Heading(text)
        } else if self.pre > 0 {
            Block::Preformatted(text)
        } else if self.quote > 0 {
            Block::Quote(text)
        } else {
            Block::Paragraph(text)
        });
    }
}

/// Source line breaks inside text are just spaces in HTML; only tags break lines.
fn inline_text(s: &str) -> String {
    decode_entities(&s.replace(['\n', '\r', '\t'], " "))
}

/// Collapse runs of spaces in each line and keep at most one blank line between paragraphs.
fn tidy(s: &str) -> String {
    let mut out = String::new();
    let mut blank = true;
    for line in s.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
        } else {
            out.push_str(&line);
            out.push('\n');
            blank = false;
        }
    }
    out.trim_end().to_string()
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let decoded = after.find(';').filter(|&end| end <= 10).and_then(|end| {
            let name = &after[..end];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                "lsquo" => Some('‘'),
                "rsquo" => Some('’'),
                "ldquo" => Some('“'),
                "rdquo" => Some('”'),
                n if n.starts_with("#x") || n.starts_with("#X") => {
                    u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32)
                }
                n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escape text for XML element content and attribute values.
pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_keeps_paragraphs_and_drops_markup() {
        let html = r#"<?xml version="1.0"?><html><head><title>T</title><style>p{}</style></head>
            <body><h1>Chapter&nbsp;1</h1><!-- a > b --><p>Tom &amp; <i>Jerry</i>
            ran.</p><p>Line<br/>two &#8212; &#x41;</p><script>x<y</script></body></html>"#;
        assert_eq!(html_to_text(html), "Chapter 1\n\nTom & Jerry ran.\n\nLine\ntwo — A");
    }

    #[test]
    fn unknown_entities_and_stray_ampersands_survive() {
        assert_eq!(html_to_text("a & b &bogus; c"), "a & b &bogus; c");
    }

    #[test]
    fn blocks_keep_their_kind() {
        let html = "<body><h2>One <em>A</em></h2><p>Tom\n ran.<br/>Far</p><blockquote><p>Said</p></blockquote><pre>  a &lt; b\n  c</pre>loose</body>";
        assert_eq!(
            html_to_blocks(html),
            [
                Block::Heading("One A".into()),
                Block::Paragraph("Tom ran.\nFar".into()),
                Block::Quote("Said".into()),
                Block::Preformatted("  a < b\n  c".into()),
                Block::Paragraph("loose".into()),
            ]
        );
    }
}
