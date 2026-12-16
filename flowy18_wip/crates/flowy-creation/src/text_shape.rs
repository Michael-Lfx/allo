//! BOM, newline style, and the front-matter fence of one text file.
//!
//! Rendering uses the file's original newline and BOM. Normalization edits
//! lines in place and writes them back through [`OwnedText::render`].

use crate::front_matter::{FrontMatter, parse_front_matter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Newline {
    Lf,
    Crlf,
}

impl Newline {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedText {
    bom: bool,
    newline: Newline,
    trailing_newline: bool,
    lines: Vec<String>,
    front_close: Option<usize>,
    front_error: Option<String>,
    front_matter: Option<FrontMatter>,
}

impl OwnedText {
    #[must_use]
    pub fn parse(source: &str) -> Self {
        let bom = source.starts_with('\u{feff}');
        let stripped = source.strip_prefix('\u{feff}').unwrap_or(source);
        let newline = if stripped.contains("\r\n") {
            Newline::Crlf
        } else {
            Newline::Lf
        };
        let (lines, trailing_newline) = split_lines(stripped);
        let mut front_close = None;
        let mut front_error = None;
        let mut front_matter = None;
        if lines.first().is_some_and(|line| line == "---") {
            if let Some(close) = lines
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, line)| line.as_str() == "---")
                .map(|(index, _)| index)
            {
                match parse_front_matter(&lines[1..close]) {
                    Ok(matter) => {
                        front_close = Some(close);
                        front_matter = Some(matter);
                    }
                    Err(message) => {
                        front_close = Some(close);
                        front_error = Some(message);
                    }
                }
            } else {
                front_error = Some(
                    "front matter is missing its closing fence".to_string(),
                );
            }
        }
        Self {
            bom,
            newline,
            trailing_newline,
            lines,
            front_close,
            front_error,
            front_matter,
        }
    }

    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    #[must_use]
    pub const fn front_matter(&self) -> Option<&FrontMatter> {
        self.front_matter.as_ref()
    }

    #[must_use]
    pub fn front_error(&self) -> Option<&str> {
        self.front_error.as_deref()
    }

    #[must_use]
    pub fn body_lines(&self) -> &[String] {
        if let Some(close) = self.front_close {
            return self.lines.get(close + 1..).unwrap_or(&[]);
        }
        if self.lines.first().is_some_and(|line| line == "---") {
            return self.lines.get(1..).unwrap_or(&[]);
        }
        &self.lines
    }

    #[must_use]
    pub fn render(&self, lines: &[String]) -> String {
        render_lines(self.bom, self.newline, self.trailing_newline, lines)
    }
}

fn render_lines(
    bom: bool,
    newline: Newline,
    trailing_newline: bool,
    lines: &[String],
) -> String {
    let mut out = String::new();
    if bom {
        out.push('\u{feff}');
    }
    for (index, line) in lines.iter().enumerate() {
        out.push_str(line);
        let last = index + 1 == lines.len();
        if !last || trailing_newline {
            out.push_str(newline.as_str());
        }
    }
    out
}

fn split_lines(source: &str) -> (Vec<String>, bool) {
    if source.is_empty() {
        return (Vec::new(), false);
    }
    let mut lines = Vec::new();
    let mut rest = source;
    let mut saw_newline = false;
    while let Some(index) = rest.find('\n') {
        let (mut line, after) = rest.split_at(index);
        if let Some(stripped) = line.strip_suffix('\r') {
            line = stripped;
        }
        lines.push(line.to_string());
        rest = after.get(1..).unwrap_or("");
        saw_newline = true;
    }
    if rest.is_empty() && saw_newline {
        return (lines, true);
    }
    let tail = rest.strip_suffix('\r').unwrap_or(rest);
    lines.push(tail.to_string());
    (lines, false)
}
