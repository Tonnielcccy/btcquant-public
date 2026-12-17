//! Python 编辑器的轻量词法高亮；不创建语言服务器或后台进程。
use iced::advanced::text::highlighter::{Format, Highlighter};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Builtin,
    String,
    Comment,
    Number,
    Variable,
    Function,
    Type,
    Unicode,
}
pub struct Python {
    line: usize,
    quotes: Vec<Option<u8>>,
}
impl Highlighter for Python {
    type Settings = bool;
    type Highlight = Token;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, Token)>;
    fn new(_: &bool) -> Self {
        Self {
            line: 0,
            quotes: vec![None],
        }
    }
    fn update(&mut self, _: &bool) {
        self.line = 0;
        self.quotes = vec![None];
    }
    fn change_line(&mut self, line: usize) {
        self.line = line.min(self.quotes.len().saturating_sub(1));
        self.quotes.truncate(self.line + 1);
    }
    fn current_line(&self) -> usize {
        self.line
    }
    fn highlight_line(&mut self, text: &str) -> Self::Iterator<'_> {
        let mut quote = self.quotes[self.line];
        let mut out = vec![];
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            if let Some(q) = quote {
                while i < bytes.len() {
                    if bytes[i..].starts_with(&[q, q, q]) {
                        i += 3;
                        quote = None;
                        break;
                    }
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += text[i..].chars().next().unwrap().len_utf8();
                    }
                }
                out.push((start..i, Token::String));
            } else if bytes[i] == b'#' {
                out.push((i..bytes.len(), Token::Comment));
                break;
            } else if matches!(bytes[i], b'\'' | b'"') {
                let q = bytes[i];
                if bytes[i..].starts_with(&[q, q, q]) {
                    quote = Some(q);
                    i += 3;
                    while i < bytes.len() {
                        if bytes[i..].starts_with(&[q, q, q]) {
                            i += 3;
                            quote = None;
                            break;
                        }
                        if bytes[i] == b'\\' {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += text[i..].chars().next().unwrap().len_utf8();
                        }
                    }
                } else {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == q {
                            i += 1;
                            break;
                        }
                        if bytes[i] == b'\\' {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += text[i..].chars().next().unwrap().len_utf8();
                        }
                    }
                }
                out.push((start..i, Token::String));
            } else if bytes[i].is_ascii_digit() {
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_'))
                {
                    i += 1;
                }
                out.push((start..i, Token::Number));
            } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &text[start..i];
                let token = if matches!(
                    word,
                    "False"
                        | "None"
                        | "True"
                        | "and"
                        | "as"
                        | "assert"
                        | "async"
                        | "await"
                        | "break"
                        | "class"
                        | "continue"
                        | "def"
                        | "del"
                        | "elif"
                        | "else"
                        | "except"
                        | "finally"
                        | "for"
                        | "from"
                        | "global"
                        | "if"
                        | "import"
                        | "in"
                        | "is"
                        | "lambda"
                        | "nonlocal"
                        | "not"
                        | "or"
                        | "pass"
                        | "raise"
                        | "return"
                        | "try"
                        | "while"
                        | "with"
                        | "yield"
                        | "match"
                        | "case"
                ) {
                    Some(Token::Keyword)
                } else if matches!(
                    word,
                    "abs"
                        | "all"
                        | "any"
                        | "bool"
                        | "dict"
                        | "enumerate"
                        | "float"
                        | "int"
                        | "len"
                        | "list"
                        | "max"
                        | "min"
                        | "object"
                        | "open"
                        | "print"
                        | "range"
                        | "round"
                        | "set"
                        | "sorted"
                        | "str"
                        | "sum"
                        | "super"
                        | "tuple"
                        | "zip"
                        | "Exception"
                        | "ValueError"
                        | "TypeError"
                ) {
                    Some(Token::Builtin)
                } else {
                    Some(
                        if text[..start].trim_end().ends_with("def")
                            || (!word.chars().next().is_some_and(char::is_uppercase)
                                && text[i..].trim_start().starts_with('('))
                        {
                            Token::Function
                        } else if text[..start].trim_end().ends_with("class")
                            || (word.chars().next().is_some_and(char::is_uppercase)
                                && word.chars().any(char::is_lowercase))
                        {
                            Token::Type
                        } else {
                            Token::Variable
                        },
                    )
                };
                if let Some(token) = token {
                    out.push((start..i, token));
                }
            } else {
                let character = text[i..].chars().next().unwrap();
                i += character.len_utf8();
                if !character.is_ascii() {
                    out.push((start..i, Token::Unicode));
                }
            }
        }
        self.line += 1;
        self.quotes.truncate(self.line);
        self.quotes.push(quote);
        out.into_iter()
    }
}
pub fn format(token: &Token, _: &iced::Theme) -> Format<iced::Font> {
    let light = crate::theme::is_light();
    let rgb = match (token, light) {
        (Token::Keyword, false) => (191, 155, 244),
        (Token::Keyword, true) => (113, 55, 153),
        (Token::Builtin, false) => (110, 192, 220),
        (Token::Builtin, true) => (20, 103, 139),
        (Token::String, false) => (159, 195, 139),
        (Token::String, true) => (58, 114, 64),
        (Token::Comment, false) => (122, 143, 162),
        (Token::Comment, true) => (100, 112, 124),
        (Token::Number, false) => (224, 173, 112),
        (Token::Number, true) => (156, 93, 34),
        (Token::Variable, false) => (156, 220, 254),
        (Token::Variable, true) => (22, 77, 125),
        (Token::Function, false) => (220, 220, 170),
        (Token::Function, true) => (121, 81, 13),
        (Token::Type, false) => (78, 201, 176),
        (Token::Type, true) => (24, 111, 101),
        (Token::Unicode, false) => (222, 229, 240),
        (Token::Unicode, true) => (30, 42, 61),
    };
    Format {
        color: Some(iced::Color::from_rgb8(rgb.0, rgb.1, rgb.2)),
        font: matches!(token, Token::String | Token::Comment | Token::Unicode)
            .then_some(iced::Font::with_name("Noto Sans SC")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_highlighting_tracks_docstrings_and_resets_after_edits() {
        let mut h = Python::new(&false);
        let tokens: Vec<_> = h.highlight_line("def run(): # 测试").collect();
        assert!(tokens.iter().any(|(_, t)| *t == Token::Keyword));
        let _: Vec<_> = h.highlight_line("    \"\"\"中文说明").collect();
        let tokens: Vec<_> = h.highlight_line("继续说明\"\"\"; return 42").collect();
        assert!(tokens.iter().any(|(_, t)| *t == Token::String));
        assert!(tokens.iter().any(|(_, t)| *t == Token::Keyword));
        h.change_line(1);
        let tokens: Vec<_> = h.highlight_line("print('中文')").collect();
        assert!(tokens.iter().any(|(_, t)| *t == Token::Builtin));
        for (range, _) in tokens {
            assert!("print('中文')".get(range).is_some());
        }
    }

    #[test]
    fn variables_constants_parameters_calls_and_types_have_distinct_tokens() {
        let source = "risk = Decimal('0.01'); PARAMETERS = dict(entry=55); run(risk)";
        let tokens: Vec<_> = Python::new(&false).highlight_line(source).collect();
        let token_for = |word: &str| {
            tokens
                .iter()
                .find(|(r, _)| &source[r.clone()] == word)
                .unwrap()
                .1
        };
        assert_eq!(token_for("risk"), Token::Variable);
        assert_eq!(token_for("PARAMETERS"), Token::Variable);
        assert_eq!(token_for("entry"), Token::Variable);
        assert_eq!(token_for("Decimal"), Token::Type);
        assert_eq!(token_for("dict"), Token::Builtin);
        assert_eq!(token_for("run"), Token::Function);
        assert_eq!(
            tokens.iter().filter(|(_, t)| *t == Token::Variable).count(),
            4
        );
    }
}
