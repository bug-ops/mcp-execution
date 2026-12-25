//! Shell tokenizer of the tests that run or parse the commands the project prints.
//!
//! Included by path, not through `common`, so that it also builds without `test-fixtures`.

use std::iter::Peekable;
use std::str::Chars;

/// One shell word and whether it was written as a single `'...'` literal.
#[derive(Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub single_quoted: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Token {
    Word(Word),
    /// `|`, `||`, `&&`, `;` or `&`.
    Separator,
    /// `>`, `>>`, `<`, `&>`; the word that follows is the target.
    Redirect,
}

fn read_word(chars: &mut Peekable<Chars<'_>>) -> Result<Word, String> {
    let mut text = String::new();
    let mut single_segments = 0;
    let mut other = false;
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() || matches!(c, '|' | '&' | ';' | '<' | '>') {
            break;
        }
        chars.next();
        match c {
            '\'' => {
                single_segments += 1;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => text.push(ch),
                        None => return Err("unterminated single quote".to_owned()),
                    }
                }
            }
            '"' => {
                other = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\' | '$' | '`')) => text.push(ch),
                            Some(ch) => {
                                text.push('\\');
                                text.push(ch);
                            }
                            None => return Err("unterminated double quote".to_owned()),
                        },
                        Some(ch) => text.push(ch),
                        None => return Err("unterminated double quote".to_owned()),
                    }
                }
            }
            '\\' => {
                other = true;
                text.push(chars.next().ok_or("dangling backslash")?);
            }
            _ => {
                other = true;
                text.push(c);
            }
        }
    }
    Ok(Word {
        text,
        single_quoted: single_segments == 1 && !other,
    })
}

/// Splits one shell line into words and operators; a `#` comment ends it.
pub fn tokenize(line: &str) -> Result<Vec<Token>, String> {
    let mut chars = line.chars().peekable();
    let mut tokens = Vec::new();
    while let Some(&c) = chars.peek() {
        match c {
            c if c.is_whitespace() => {
                chars.next();
            }
            '#' => break,
            '|' | ';' => {
                chars.next();
                if c == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
                tokens.push(Token::Separator);
            }
            '&' => {
                chars.next();
                match chars.peek() {
                    Some('&') => {
                        chars.next();
                        tokens.push(Token::Separator);
                    }
                    Some('>') => {
                        chars.next();
                        if chars.peek() == Some(&'>') {
                            chars.next();
                        }
                        tokens.push(Token::Redirect);
                    }
                    _ => tokens.push(Token::Separator),
                }
            }
            '<' | '>' => {
                chars.next();
                if c == '>' && chars.peek() == Some(&'>') {
                    chars.next();
                }
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
                tokens.push(Token::Redirect);
            }
            _ => {
                let word = read_word(&mut chars)?;
                let is_fd = !word.text.is_empty() && word.text.bytes().all(|b| b.is_ascii_digit());
                if is_fd && matches!(chars.peek(), Some('<' | '>')) {
                    continue;
                }
                tokens.push(Token::Word(word));
            }
        }
    }
    Ok(tokens)
}
