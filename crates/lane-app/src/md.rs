//! Just enough Markdown to draw a description: headings, lists, checkboxes, code, quotes and
//! rules, one block each. Bold, italics, inline code and links inside a block are left in its
//! text for the interface's styled text to draw.

pub const PARAGRAPH: i32 = 0;
pub const HEADING: i32 = 1;
pub const BULLET: i32 = 2;
pub const CHECKBOX: i32 = 3;
pub const CODE: i32 = 4;
pub const QUOTE: i32 = 5;
pub const NUMBERED: i32 = 6;
pub const RULE: i32 = 7;

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: i32,
    pub text: String,
    /// A heading's level (1 to 3), or a numbered item's number.
    pub level: i32,
    pub checked: bool,
    /// The line a checkbox is on, counted from 0.
    pub line: usize,
}

impl Block {
    fn new(kind: i32, text: impl Into<String>) -> Self {
        Block { kind, text: text.into(), level: 0, checked: false, line: 0 }
    }
}

/// The text after a list marker ("- ", "* ", "+ "), if the line starts with one.
fn after_bullet(s: &str) -> Option<&str> {
    ["- ", "* ", "+ "].iter().find_map(|m| s.strip_prefix(m))
}

/// A checkbox line: whether it is ticked, and its text.
fn checkbox(s: &str) -> Option<(bool, &str)> {
    let rest = after_bullet(s)?;
    if let Some(text) = rest.strip_prefix("[ ]") {
        return Some((false, text.trim_start()));
    }
    let text = rest.strip_prefix("[x]").or_else(|| rest.strip_prefix("[X]"))?;
    Some((true, text.trim_start()))
}

fn heading(s: &str) -> Option<(i32, &str)> {
    let level = s.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let text = s[level..].strip_prefix(' ')?;
    Some((level.min(3) as i32, text.trim().trim_end_matches('#').trim_end()))
}

fn rule(s: &str) -> bool {
    let mut marks = s.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else { return false };
    "-*_".contains(first) && s.chars().filter(|c| !c.is_whitespace()).count() >= 3 && marks.all(|c| c == first)
}

fn numbered(s: &str) -> Option<(i32, &str)> {
    let digits = s.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 6 {
        return None;
    }
    let rest = s[digits..].strip_prefix(". ").or_else(|| s[digits..].strip_prefix(") "))?;
    Some((s[..digits].parse().ok()?, rest.trim_start()))
}

pub fn blocks(source: &str) -> Vec<Block> {
    fn flush(out: &mut Vec<Block>, para: &mut Vec<&str>, quote: &mut Vec<&str>) {
        if !para.is_empty() {
            out.push(Block::new(PARAGRAPH, para.join(" ")));
            para.clear();
        }
        if !quote.is_empty() {
            out.push(Block::new(QUOTE, quote.join(" ")));
            quote.clear();
        }
    }

    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut quote: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    for (line, raw) in source.lines().enumerate() {
        let s = raw.trim();
        if let Some(lines) = code.as_mut() {
            if s.starts_with("```") {
                out.push(Block::new(CODE, lines.join("\n")));
                code = None;
            } else {
                lines.push(raw.trim_end());
            }
            continue;
        }
        if s.starts_with("```") {
            flush(&mut out, &mut para, &mut quote);
            code = Some(Vec::new());
        } else if s.is_empty() {
            flush(&mut out, &mut para, &mut quote);
        } else if let Some((level, text)) = heading(s) {
            flush(&mut out, &mut para, &mut quote);
            out.push(Block { level, ..Block::new(HEADING, text) });
        } else if rule(s) {
            flush(&mut out, &mut para, &mut quote);
            out.push(Block::new(RULE, ""));
        } else if let Some((checked, text)) = checkbox(s) {
            flush(&mut out, &mut para, &mut quote);
            out.push(Block { checked, line, ..Block::new(CHECKBOX, text) });
        } else if let Some(text) = after_bullet(s) {
            flush(&mut out, &mut para, &mut quote);
            out.push(Block::new(BULLET, text.trim_start()));
        } else if let Some((number, text)) = numbered(s) {
            flush(&mut out, &mut para, &mut quote);
            out.push(Block { level: number, ..Block::new(NUMBERED, text) });
        } else if let Some(text) = s.strip_prefix('>') {
            if !para.is_empty() {
                flush(&mut out, &mut para, &mut quote);
            }
            quote.push(text.trim_start());
        } else {
            if !quote.is_empty() {
                flush(&mut out, &mut para, &mut quote);
            }
            para.push(s);
        }
    }
    if let Some(lines) = code {
        out.push(Block::new(CODE, lines.join("\n")));
    }
    flush(&mut out, &mut para, &mut quote);
    out
}

/// The source with the checkbox on `line` ticked or unticked. `None` when that line has none.
pub fn toggle(source: &str, line: usize) -> Option<String> {
    let mut lines: Vec<String> = source.split('\n').map(str::to_string).collect();
    let target = lines.get_mut(line)?;
    let (checked, _) = checkbox(target.trim())?;
    *target = if checked { target.replacen("[x]", "[ ]", 1).replacen("[X]", "[ ]", 1) } else { target.replacen("[ ]", "[x]", 1) };
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_usual_blocks() {
        let b = blocks("# Plan\n\nFirst line\nsecond line\n\n- one\n- [ ] todo\n- [x] done\n1. step\n> said\n> more\n\n---\n```\nlet a = 1;\n  b\n```\ntail");
        let kinds: Vec<i32> = b.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, [HEADING, PARAGRAPH, BULLET, CHECKBOX, CHECKBOX, NUMBERED, QUOTE, RULE, CODE, PARAGRAPH]);
        assert_eq!(b[1].text, "First line second line");
        assert_eq!((b[3].checked, b[3].line), (false, 6));
        assert_eq!((b[4].checked, b[4].line), (true, 7));
        assert_eq!(b[5].level, 1);
        assert_eq!(b[6].text, "said more");
        assert_eq!(b[8].text, "let a = 1;\n  b");
    }

    #[test]
    fn a_dash_item_is_not_a_rule() {
        assert_eq!(blocks("- item")[0].kind, BULLET);
        assert_eq!(blocks("- - -")[0].kind, RULE);
        assert_eq!(blocks("#hashtag")[0].kind, PARAGRAPH);
    }

    #[test]
    fn toggles_a_checkbox_in_place() {
        let src = "intro\n- [ ] a\n- [x] b";
        assert_eq!(toggle(src, 1).unwrap(), "intro\n- [x] a\n- [x] b");
        assert_eq!(toggle(src, 2).unwrap(), "intro\n- [ ] a\n- [ ] b");
        assert_eq!(toggle(src, 0), None);
        assert_eq!(toggle(src, 9), None);
    }
}
