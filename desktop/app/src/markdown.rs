//! The Markdown that models write, read into blocks for the transcript:
//! paragraphs, headings, lists, quotes, code fences, tables (kept as
//! monospaced text) and rules, with strong, emphasis, code and links inline.
//! What it does not know stays as written.

use crate::widgets::rich::{Span, SpanKind};

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Para(Vec<Span>),
    Heading(u8, Vec<Span>),
    /// One list item: its marker ("•" or "3."), depth, and text.
    Item {
        marker: String,
        depth: usize,
        spans: Vec<Span>,
    },
    Quote(Vec<Span>),
    Code {
        lang: String,
        text: String,
    },
    Rule,
}

fn fence(line: &str) -> Option<(&str, usize)> {
    let t = line.trim_start();
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let n = t.chars().take_while(|&c| c == ch).count();
    (n >= 3).then(|| (&t[n..], n))
}

fn list_marker(line: &str) -> Option<(String, usize, &str)> {
    let indent = line.len() - line.trim_start().len();
    let t = line.trim_start();
    for b in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(b) {
            return Some(("•".to_string(), indent / 2, rest));
        }
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits < 4 {
        let rest = &t[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{}.", &t[..digits]), indent / 2, r));
        }
    }
    None
}

fn is_rule(t: &str) -> bool {
    let s: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    s.len() >= 3
        && (s.chars().all(|c| c == '-')
            || s.chars().all(|c| c == '*')
            || s.chars().all(|c| c == '_'))
}

pub fn parse(src: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(inline(&para.join("\n"))));
            para.clear();
        }
    };
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if let Some((lang, n)) = fence(line) {
            flush(&mut para, &mut out);
            let mark = line.trim_start().chars().next().unwrap_or('`');
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() {
                if let Some((rest, m)) = fence(lines[i]) {
                    if m >= n && rest.trim().is_empty() && lines[i].trim_start().starts_with(mark) {
                        break;
                    }
                }
                body.push(lines[i]);
                i += 1;
            }
            out.push(Block::Code {
                lang: lang.trim().to_string(),
                text: body.join("\n"),
            });
            i += 1;
            continue;
        }
        if t.is_empty() {
            flush(&mut para, &mut out);
            i += 1;
            continue;
        }
        if t.starts_with('|') {
            flush(&mut para, &mut out);
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(lines[i].trim());
                i += 1;
            }
            out.push(Block::Code {
                lang: String::new(),
                text: rows.join("\n"),
            });
            continue;
        }
        if is_rule(t) && para.is_empty() {
            out.push(Block::Rule);
            i += 1;
            continue;
        }
        let hashes = t.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            flush(&mut para, &mut out);
            out.push(Block::Heading(
                hashes as u8,
                inline(t[hashes..].trim().trim_end_matches('#').trim()),
            ));
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix('>') {
            flush(&mut para, &mut out);
            let mut q = vec![rest.trim_start()];
            i += 1;
            while i < lines.len() {
                match lines[i].trim().strip_prefix('>') {
                    Some(r) => q.push(r.trim_start()),
                    None => break,
                }
                i += 1;
            }
            out.push(Block::Quote(inline(&q.join("\n"))));
            continue;
        }
        if let Some((marker, depth, rest)) = list_marker(line) {
            flush(&mut para, &mut out);
            let mut text = vec![rest.to_string()];
            i += 1;
            // Lines indented under an item continue it.
            while i < lines.len()
                && !lines[i].trim().is_empty()
                && list_marker(lines[i]).is_none()
                && fence(lines[i]).is_none()
                && lines[i].starts_with("  ")
            {
                text.push(lines[i].trim().to_string());
                i += 1;
            }
            out.push(Block::Item {
                marker,
                depth: depth.min(4),
                spans: inline(&text.join("\n")),
            });
            continue;
        }
        para.push(t);
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

/// Inline styles. Unclosed markers stay as typed, so a half-streamed
/// `**bold` reads as text until its end arrives.
pub fn inline(src: &str) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut plain = String::new();
    let push = |spans: &mut Vec<Span>, text: String, kind: SpanKind| {
        if text.is_empty() {
            return;
        }
        if let (Some(last), SpanKind::Plain) = (spans.last_mut(), &kind) {
            if last.kind == SpanKind::Plain {
                last.text.push_str(&text);
                return;
            }
        }
        spans.push(Span { text, kind });
    };
    let b = src.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        // Code: `x` or ``x``.
        if b[i] == b'`' {
            let ticks = rest.bytes().take_while(|&c| c == b'`').count();
            let close = "`".repeat(ticks);
            if let Some(end) = rest[ticks..].find(&close) {
                push(&mut spans, std::mem::take(&mut plain), SpanKind::Plain);
                let code = rest[ticks..ticks + end].trim();
                push(&mut spans, code.to_string(), SpanKind::Code);
                i += ticks + end + ticks;
                continue;
            }
        }
        // Strong: **x** or __x__.
        if rest.starts_with("**") || rest.starts_with("__") {
            let m = &rest[..2];
            if let Some(end) = rest[2..].find(m) {
                if end > 0 {
                    push(&mut spans, std::mem::take(&mut plain), SpanKind::Plain);
                    for s in inline(&rest[2..2 + end]) {
                        let kind = if s.kind == SpanKind::Plain || s.kind == SpanKind::Em {
                            SpanKind::Strong
                        } else {
                            s.kind
                        };
                        push(&mut spans, s.text, kind);
                    }
                    i += 2 + end + 2;
                    continue;
                }
            }
        }
        // Emphasis: *x* or _x_ (an underscore inside a word is a letter).
        if (b[i] == b'*' || b[i] == b'_') && rest.len() > 2 && !rest[1..].starts_with(' ') {
            let before_ok = i == 0
                || !src[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric());
            if b[i] == b'*' || before_ok {
                let m = b[i] as char;
                if let Some(end) = rest[1..].find(m) {
                    let after = &rest[1 + end + 1..];
                    let after_ok =
                        m == '*' || !after.chars().next().is_some_and(|c| c.is_alphanumeric());
                    if end > 0 && !rest[1..1 + end].ends_with(' ') && after_ok {
                        push(&mut spans, std::mem::take(&mut plain), SpanKind::Plain);
                        push(&mut spans, rest[1..1 + end].to_string(), SpanKind::Em);
                        i += 1 + end + 1;
                        continue;
                    }
                }
            }
        }
        // Link: [text](url).
        if b[i] == b'[' {
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close + 2..].find(')') {
                    let text = &rest[1..close];
                    let url = &rest[close + 2..close + 2 + end];
                    if !text.contains('\n') && !url.contains(' ') && !url.is_empty() {
                        push(&mut spans, std::mem::take(&mut plain), SpanKind::Plain);
                        push(
                            &mut spans,
                            text.to_string(),
                            SpanKind::Link(url.to_string()),
                        );
                        i += close + 2 + end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = rest.chars().next().expect("i < len");
        plain.push(ch);
        i += ch.len_utf8();
    }
    push(&mut spans, plain, SpanKind::Plain);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(spans: &[Span]) -> Vec<(&str, &SpanKind)> {
        spans.iter().map(|s| (s.text.as_str(), &s.kind)).collect()
    }

    #[test]
    fn inline_styles() {
        let s = inline("a **b** `c` *d* [e](http://x) snake_case_name");
        let k = kinds(&s);
        assert_eq!(k[0], ("a ", &SpanKind::Plain));
        assert_eq!(k[1], ("b", &SpanKind::Strong));
        assert_eq!(k[3], ("c", &SpanKind::Code));
        assert_eq!(k[5], ("d", &SpanKind::Em));
        assert_eq!(k[7], ("e", &SpanKind::Link("http://x".into())));
        assert_eq!(k[8], (" snake_case_name", &SpanKind::Plain));
    }

    #[test]
    fn unclosed_markers_stay() {
        let s = inline("half **streamed");
        assert_eq!(
            s,
            vec![Span {
                text: "half **streamed".into(),
                kind: SpanKind::Plain
            }]
        );
    }

    #[test]
    fn blocks() {
        let b = parse(
            "# Title\n\npara one\nstill one\n\n- a\n- b\n  more b\n\n```rust\nfn x() {}\n```\n> quote\n\n---\n| a | b |\n|---|---|",
        );
        assert!(matches!(&b[0], Block::Heading(1, _)));
        assert!(matches!(&b[1], Block::Para(s) if s[0].text == "para one\nstill one"));
        assert!(matches!(&b[2], Block::Item { marker, .. } if marker == "•"));
        assert!(matches!(&b[3], Block::Item { spans, .. } if spans[0].text == "b\nmore b"));
        assert!(
            matches!(&b[4], Block::Code { lang, text } if lang == "rust" && text == "fn x() {}")
        );
        assert!(matches!(&b[5], Block::Quote(_)));
        assert_eq!(b[6], Block::Rule);
        assert!(matches!(&b[7], Block::Code { text, .. } if text.starts_with("| a")));
    }

    #[test]
    fn open_fence_while_streaming() {
        let b = parse("text\n```py\nprint(1)");
        assert!(matches!(&b[1], Block::Code { text, .. } if text == "print(1)"));
    }
}
