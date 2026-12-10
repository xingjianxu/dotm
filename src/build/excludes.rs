//! Shared matching for recursive companion trees and import sources.
use std::path::Path;

pub struct Excludes(Vec<Pattern>);

struct Pattern {
    basename: bool,
    parts: Vec<Part>,
}

enum Part {
    Recursive,
    Name(Vec<Token>),
}

enum Token {
    Literal(char),
    Any,
    Star,
}

impl Excludes {
    pub fn new(patterns: &[String]) -> Result<Self, String> {
        patterns
            .iter()
            .map(|pattern| Pattern::parse(pattern))
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn matches(&self, path: &Path) -> bool {
        if path.as_os_str().is_empty() || self.0.is_empty() {
            return false;
        }
        let parts: Vec<_> = path.iter().collect();
        self.0.iter().any(|pattern| {
            if pattern.basename {
                pattern.parts[0].matches(parts.last().unwrap().to_string_lossy().as_ref())
            } else {
                let mut matched = vec![false; parts.len() + 1];
                matched[0] = true;
                for (index, part) in pattern.parts.iter().enumerate() {
                    match part {
                        Part::Recursive => {
                            if index + 1 == pattern.parts.len() {
                                // A trailing /** matches descendants, preserving the named directory.
                                matched.rotate_right(1);
                                matched[0] = false;
                            }
                            for i in 1..matched.len() {
                                matched[i] |= matched[i - 1];
                            }
                        }
                        Part::Name(_) => {
                            for i in (1..matched.len()).rev() {
                                matched[i] =
                                    matched[i - 1] && part.matches(&parts[i - 1].to_string_lossy());
                            }
                            matched[0] = false;
                        }
                    }
                }
                matched[parts.len()]
            }
        })
    }

    pub fn matches_or_ancestor(&self, path: &Path) -> bool {
        path.ancestors().any(|parent| self.matches(parent))
    }
}

impl Pattern {
    fn parse(value: &str) -> Result<Self, String> {
        let invalid = || {
            format!(
                "invalid exclude pattern {value:?}: expected a nonempty relative glob with no '.', '..' or empty components"
            )
        };
        let mut parts = Vec::new();
        for component in value.split('/') {
            if matches!(component, "" | "." | "..") || component.contains('\0') {
                return Err(invalid());
            }
            if component == "**" {
                parts.push(Part::Recursive);
                continue;
            }
            let mut tokens = Vec::new();
            let mut chars = component.chars();
            while let Some(ch) = chars.next() {
                tokens.push(match ch {
                    '*' => Token::Star,
                    '?' => Token::Any,
                    '\\' => match chars.next() {
                        Some(ch @ ('*' | '?' | '\\')) => Token::Literal(ch),
                        _ => return Err(format!("invalid escape in exclude pattern {value:?}")),
                    },
                    ch => Token::Literal(ch),
                });
            }
            parts.push(Part::Name(tokens));
        }
        Ok(Self {
            basename: !value.contains('/'),
            parts,
        })
    }
}

impl Part {
    fn matches(&self, name: &str) -> bool {
        let Self::Name(tokens) = self else {
            return true;
        };
        let chars: Vec<_> = name.chars().collect();
        let mut matched = vec![false; chars.len() + 1];
        matched[0] = true;
        for token in tokens {
            match token {
                Token::Star => {
                    for i in 1..matched.len() {
                        matched[i] |= matched[i - 1];
                    }
                }
                _ => {
                    for i in (1..matched.len()).rev() {
                        matched[i] = matched[i - 1]
                            && match token {
                                Token::Literal(ch) => *ch == chars[i - 1],
                                _ => true,
                            };
                    }
                    matched[0] = false;
                }
            }
        }
        matched[chars.len()]
    }
}

/// Translate an import-root pattern to the original declaration root.
pub fn scope_exclude(prefix: &str, pattern: &str) -> String {
    if prefix.is_empty() {
        return pattern.to_owned();
    }
    let mut escaped = String::new();
    for ch in prefix.chars() {
        if matches!(ch, '*' | '?' | '\\') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    if pattern.contains('/') {
        format!("{escaped}/{pattern}")
    } else {
        let name = if pattern == "**" { "*" } else { pattern };
        format!("{escaped}/**/{name}")
    }
}
