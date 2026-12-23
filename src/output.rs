use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};

use clap::ValueEnum;
use console::{Style, Term, measure_text_width};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Color {
    #[default]
    Auto,
    Always,
    Never,
}

impl Color {
    pub(crate) fn resolve_with_config(cli: Option<Self>, configured: Option<&str>) -> Self {
        cli.or_else(|| configured.and_then(|value| Self::from_str(value, false).ok()))
            .unwrap_or_default()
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IconMode {
    #[default]
    Auto,
    Unicode,
    Emoji,
    Ascii,
    Never,
}

impl IconMode {
    pub(crate) fn resolve_with_config(cli: Option<Self>, configured: Option<&str>) -> Self {
        cli.or_else(|| configured.and_then(|value| Self::from_str(value, false).ok()))
            .unwrap_or_default()
    }

    fn resolve(self, terminal: bool, term: Option<&OsStr>) -> Self {
        match self {
            Self::Auto if terminal && term != Some(OsStr::new("dumb")) => Self::Unicode,
            Self::Auto => Self::Never,
            explicit => explicit,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum HeadingIcon {
    Host,
    Build,
    Check,
    Doctor,
    Package,
    Account,
    Resource,
    Disk,
    Service,
    Environment,
    Action,
    Attention,
    Secrets,
    Summary,
}

impl HeadingIcon {
    fn prefix(self, mode: IconMode) -> Option<&'static str> {
        let (unicode, emoji, ascii) = match self {
            Self::Host => ("◇", "🖥️", "[HOST]"),
            Self::Build => ("▪", "📦", "[BUILD]"),
            Self::Check => ("▪", "🔍", "[CHECK]"),
            Self::Doctor => ("▪", "🩺", "[DOCTOR]"),
            Self::Package => ("▪", "📦", "[PKG]"),
            Self::Account => ("▪", "👤", "[USER]"),
            Self::Resource => ("▪", "📄", "[FILE]"),
            Self::Disk => ("▪", "💾", "[DISK]"),
            Self::Service => ("▪", "⚙️", "[SVC]"),
            Self::Environment => ("▪", "🌐", "[ENV]"),
            Self::Action => ("▪", "🔧", "[ACTION]"),
            Self::Attention => ("▪", "⚠️", "[NOTE]"),
            Self::Secrets => ("▪", "🔐", "[SECRET]"),
            Self::Summary => ("◇", "📋", "[SUMMARY]"),
        };
        match mode {
            IconMode::Unicode => Some(unicode),
            IconMode::Emoji => Some(emoji),
            IconMode::Ascii => Some(ascii),
            IconMode::Auto | IconMode::Never => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Output {
    pub(crate) terminal: bool,
    pub(crate) color: bool,
    pub(crate) width: usize,
    pub(crate) verbose: bool,
    pub(crate) icons: IconMode,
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

#[derive(Clone, Copy)]
pub(crate) enum DiagnosticKind {
    Error,
    Warning,
}

impl Output {
    pub(crate) fn new(color: Color, verbose: bool) -> Self {
        Self::for_stream(io::stdout().is_terminal(), Term::stdout(), color, verbose)
    }

    pub(crate) fn stderr(color: Color) -> Self {
        Self::for_stream(io::stderr().is_terminal(), Term::stderr(), color, false)
    }

    fn for_stream(terminal: bool, term: Term, color: Color, verbose: bool) -> Self {
        let width = if terminal {
            term.size_checked()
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
            icons: IconMode::Never,
        }
    }

    pub(crate) fn with_icons(mut self, mode: IconMode) -> Self {
        self.icons = mode.resolve(self.terminal, env::var_os("TERM").as_deref());
        self
    }

    pub(crate) fn wire_icons(self) -> Option<String> {
        let mode = match self.icons {
            IconMode::Unicode => "unicode",
            IconMode::Emoji => "emoji",
            IconMode::Ascii => "ascii",
            IconMode::Auto | IconMode::Never => return None,
        };
        Some(mode.to_owned())
    }

    pub(crate) fn heading(self, icon: HeadingIcon, text: impl Display) -> String {
        match icon.prefix(self.icons) {
            Some(prefix) => self.paint(Tone::Title, format!("{prefix} {text}")),
            None => self.paint(Tone::Title, text),
        }
    }

    pub(crate) fn paint(self, tone: Tone, text: impl Display) -> String {
        self.apply_style(tone, false, text)
    }

    pub(crate) fn paint_bold(self, tone: Tone, text: impl Display) -> String {
        self.apply_style(tone, true, text)
    }

    fn apply_style(self, tone: Tone, bold: bool, text: impl Display) -> String {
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
        let style = if bold { style.bold() } else { style };
        style.force_styling(true).apply_to(text).to_string()
    }

    pub(crate) fn header(self, out: &mut impl Write, host: &str, label: &str) -> io::Result<()> {
        let title = format!("主机 {}", clean(host));
        let label = clean(label);
        if label.is_empty() {
            writeln!(
                out,
                "{}",
                self.heading(HeadingIcon::Host, format!("{title}:"))
            )
        } else {
            writeln!(
                out,
                "{} {}",
                self.heading(HeadingIcon::Host, title),
                self.paint(Tone::Muted, format!("· {label}"))
            )
        }
    }
}

pub(crate) fn write_diagnostic(
    out: &mut impl Write,
    color: Color,
    kind: DiagnosticKind,
    message: &str,
) -> io::Result<()> {
    let ui = Output::stderr(color);
    let (tone, prefix) = match kind {
        DiagnosticKind::Error => (Tone::Bad, "错误:"),
        DiagnosticKind::Warning => (Tone::Warn, "警告:"),
    };
    let label = ui.paint_bold(tone, prefix);
    let mut lines = message.lines();
    let Some(first) = lines.next() else {
        return writeln!(out, "{label}");
    };
    writeln!(out, "{label} {}", clean(first))?;
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        writeln!(out, "{}", ui.paint(Tone::Muted, clean(line)))?;
    }
    Ok(())
}

pub(crate) fn write_error(
    out: &mut impl Write,
    color: Color,
    message: impl Display,
) -> io::Result<()> {
    write_diagnostic(out, color, DiagnosticKind::Error, &message.to_string())
}

pub(crate) fn write_warning(
    out: &mut impl Write,
    color: Color,
    message: impl Display,
) -> io::Result<()> {
    write_diagnostic(out, color, DiagnosticKind::Warning, &message.to_string())
}

pub(crate) fn eprint_error(color: Color, message: impl Display) {
    let _ = write_error(&mut io::stderr().lock(), color, message);
}

pub(crate) fn eprint_warning(color: Color, message: impl Display) {
    let _ = write_warning(&mut io::stderr().lock(), color, message);
}

pub(crate) fn pad_right(text: &str, width: usize) -> String {
    let padding = width.saturating_sub(measure_text_width(text));
    format!("{text}{:padding$}", "")
}

pub(crate) fn pad_left(text: &str, width: usize) -> String {
    let padding = width.saturating_sub(measure_text_width(text));
    format!("{:padding$}{text}", "")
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
