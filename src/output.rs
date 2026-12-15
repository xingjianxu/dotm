use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};

use console::{Style, Term, measure_text_width};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Color {
    #[default]
    Auto,
    Always,
    Never,
}

impl Color {
    pub(crate) fn parse(value: &OsStr) -> Option<Self> {
        match value.to_str()? {
            "auto" => Some(Self::Auto),
            "always" => Some(Self::Always),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    fn enabled(self, terminal: bool, no_color: Option<OsString>, term: Option<OsString>) -> bool {
        match self {
            Self::Auto => {
                terminal
                    && no_color.is_none_or(|value| value.is_empty())
                    && term.as_deref() != Some(OsStr::new("dumb"))
            }
            Self::Always => true,
            Self::Never => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Output {
    pub(crate) terminal: bool,
    pub(crate) color: bool,
    pub(crate) width: usize,
    pub(crate) verbose: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Tone {
    Title,
    Good,
    Warn,
    Bad,
    Info,
    Muted,
}

impl Output {
    pub(crate) fn new(color: Color, verbose: bool) -> Self {
        let terminal = io::stdout().is_terminal();
        let width = if terminal {
            Term::stdout()
                .size_checked()
                .map(|(_, cols)| usize::from(cols))
                .filter(|&cols| cols != 0)
                .unwrap_or(80)
        } else {
            80
        };
        Self {
            terminal,
            color: color.enabled(terminal, env::var_os("NO_COLOR"), env::var_os("TERM")),
            width,
            verbose,
        }
    }

    pub(crate) fn paint(self, tone: Tone, text: impl Display) -> String {
        if !self.color {
            return text.to_string();
        }
        let style = Style::new();
        let style = match tone {
            Tone::Title => style.bold(),
            Tone::Good => style.green(),
            Tone::Warn => style.yellow(),
            Tone::Bad => style.red(),
            Tone::Info => style.cyan(),
            Tone::Muted => style.dim(),
        };
        style.force_styling(true).apply_to(text).to_string()
    }

    pub(crate) fn header(self, out: &mut impl Write, host: &str, label: &str) -> io::Result<()> {
        let title = format!("Host {}", clean(host));
        let label = clean(label);
        let heading_width = measure_text_width(&title) + measure_text_width(&label) + 8;
        if self.terminal && self.width >= 60 && heading_width < self.width && !label.is_empty() {
            let rule = "─".repeat(self.width - heading_width);
            writeln!(
                out,
                "{} {} {} {} {}",
                self.paint(Tone::Muted, "╭─"),
                self.paint(Tone::Title, title),
                self.paint(Tone::Muted, rule),
                self.paint(Tone::Title, label),
                self.paint(Tone::Muted, "─╮"),
            )
        } else if label.is_empty() {
            writeln!(out, "{}", self.paint(Tone::Title, format!("{title}:")))
        } else {
            writeln!(out, "{}  {label}", self.paint(Tone::Title, title))
        }
    }
}

pub(crate) fn clean(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        {
            result.extend(c.escape_default());
        } else {
            result.push(c);
        }
    }
    result
}
