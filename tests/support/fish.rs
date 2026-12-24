use dotm::build::{Declaration, Evaluation, FileData};
use serde_json::json;

pub const HEADER: &str = "# Managed by dotm (builtin/shell/fish)\n";
pub const DROPIN: &str = "~/.config/fish/conf.d/50-dotm.fish";

pub fn rendered(file: &Declaration) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected a plain Fish configuration file");
    };
    std::str::from_utf8(bytes).unwrap()
}

pub fn file<'a>(evaluation: &'a Evaluation, user: &str, path: &str) -> Option<&'a Declaration> {
    evaluation.declarations.iter().find(|file| {
        file.kind == "file"
            && file.target_user.as_deref() == Some(user)
            && file.arguments == [json!(path)]
    })
}

pub fn config<'a>(evaluation: &'a Evaluation, user: &str, path: &str) -> &'a str {
    let file = file(evaluation, user, path).unwrap_or_else(|| panic!("missing {user}'s {path}"));
    assert_eq!(file.attributes["owner"], user);
    assert_eq!(file.attributes["mode"], 0o600);
    assert_eq!(
        file.attributes["validate"],
        json!(["/usr/bin/fish", "--no-config", "--no-execute", "%s"])
    );
    let text = rendered(file);
    assert!(text.starts_with(HEADER));
    text
}
