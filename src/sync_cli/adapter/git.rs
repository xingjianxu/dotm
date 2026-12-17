use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::str;

use dotm::{build::ruby_command, resources};
use serde_json::json;

const HEADER: &str = "# Managed by dotm (builtin/dev/git)\n";
const FIELDS: [(&str, &str); 2] = [("name", "\tname = "), ("email", "\temail = ")];
type IdentityChanges = BTreeMap<&'static str, (String, String)>;

pub(super) fn rewrite(
    workspace: &Path,
    source: &[u8],
    line: u64,
    user: Option<&str>,
    before: &[u8],
    observed: &[u8],
) -> Result<Vec<u8>, String> {
    let changes = identity_changes(before, observed)
        .ok_or("the Git config has edits outside existing user.name and user.email values")?;
    if changes.is_empty() {
        return Err(
            "the Git identity values are unchanged; apply restores the generated format".into(),
        );
    }
    let source = str::from_utf8(source).map_err(|_| "the Ruby source is not UTF-8")?;
    let request = json!({ "source": source, "line": line, "user": user, "changes": changes });
    let inspector = resources::read_text("src/sync_cli/adapter/git.rb")
        .map_err(|error| format!("cannot load the Git reverse adapter: {error}"))?;
    let mut ruby = ruby_command(workspace)
        .args(["-e", &inspector])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start Ruby to inspect the module call: {error}"))?;
    let write = ruby
        .stdin
        .take()
        .expect("piped Ruby input")
        .write_all(request.to_string().as_bytes());
    let output = ruby
        .wait_with_output()
        .map_err(|error| format!("cannot inspect the module call: {error}"))?;
    if write.is_err() || !output.status.success() {
        return Err("cannot inspect the Ruby source for a unique literal module call".into());
    }
    serde_json::from_slice::<Option<String>>(&output.stdout)
        .ok()
        .flatten()
        .map(String::into_bytes)
        .ok_or_else(|| {
            "each changed Git identity value requires a matching static string argument".into()
        })
}

pub(super) fn equivalent(rendered: &[u8], observed: &[u8]) -> bool {
    rendered == observed
        || identity_changes(rendered, observed).is_some_and(|changes| changes.is_empty())
}

fn identity_changes(before: &[u8], observed: &[u8]) -> Option<IdentityChanges> {
    let before = str::from_utf8(before)
        .ok()?
        .strip_prefix(HEADER)?
        .strip_prefix("[user]\n")?;
    let observed = str::from_utf8(observed)
        .ok()?
        .strip_prefix(HEADER)?
        .strip_prefix("[user]\n")?;
    let mut before = before.split_inclusive('\n');
    let mut observed = observed.split_inclusive('\n');
    let mut changes = BTreeMap::new();
    // Git writes an existing field in place, sometimes dropping the renderer's quotes.
    // Preserve all bytes outside the generated identity value lines.
    for (name, prefix) in FIELDS {
        let Some(old_line) = before
            .clone()
            .next()
            .and_then(|line| line.strip_prefix(prefix))
        else {
            continue;
        };
        before.next();
        let new_line = observed.next()?.strip_prefix(prefix)?;
        if old_line != new_line {
            let old_value = git_value(old_line)?;
            let new_value = git_value(new_line)?;
            if old_value != new_value {
                changes.insert(name, (old_value, new_value));
            }
        }
    }
    before.eq(observed).then_some(changes)
}

fn git_value(line: &str) -> Option<String> {
    let line = line.strip_suffix('\n')?;
    let quoted = line.starts_with('"');
    let text = if quoted {
        line.strip_prefix('"')?.strip_suffix('"')?
    } else {
        if line.trim_matches([' ', '\t']) != line {
            return None;
        }
        line
    };

    let mut value = String::new();
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        value.push(match character {
            '\\' => match chars.next()? {
                '\\' => '\\',
                '"' => '"',
                't' => '\t',
                _ => return None,
            },
            '"' => return None,
            '#' | ';' if !quoted => return None,
            character if character.is_control() && character != '\t' => return None,
            character => character,
        });
    }
    (!value.trim_matches([' ', '\t']).is_empty()).then_some(value)
}
