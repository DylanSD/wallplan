//! architecture.json `editor`: which editor "Open in editor" opens. Port of page-safety.mjs editorTemplate.

use serde_json::Value;

pub const EDITOR_PRESETS: [(&str, &str); 8] = [
    ("vscode", "vscode://file/{path}:{line}"),
    ("vscode-insiders", "vscode-insiders://file/{path}:{line}"),
    ("vscodium", "vscodium://file/{path}:{line}"),
    ("cursor", "cursor://file/{path}:{line}"),
    ("windsurf", "windsurf://file/{path}:{line}"),
    ("zed", "zed://file/{path}:{line}"),
    ("idea", "idea://open?file={path}&line={line}"),
    ("phpstorm", "phpstorm://open?file={path}&line={line}"),
];
pub const EDITOR_SCHEMES: [&str; 17] = [
    "vscode", "vscode-insiders", "vscodium", "cursor", "windsurf", "zed", "idea", "phpstorm", "pycharm", "webstorm",
    "goland", "rubymine", "clion", "rider", "txmt", "mvim", "subl",
];

/// The template to use (`None`: VS Code, as always), or why the setting can't be used.
pub fn editor_template(value: Option<&Value>) -> Result<Option<String>, String> {
    let names = EDITOR_PRESETS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ");
    let v = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        Some(Value::String(s)) => s.trim(),
        Some(_) => return Err(format!("must be an editor's name ({names}) or a link like \"zed://file/{{path}}:{{line}}\"")),
    };
    if let Some((_, t)) = EDITOR_PRESETS.iter().find(|(k, _)| *k == v.to_lowercase()) {
        return Ok(Some(t.to_string()));
    }
    let shown = crate::util::json_str(&crate::util::shown(v));
    let scheme = v.split_once(':').map(|(s, _)| s).filter(|s| {
        let mut c = s.chars();
        c.next().is_some_and(|f| f.is_ascii_alphabetic()) && c.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    let Some(scheme) = scheme.map(str::to_lowercase) else {
        return Err(format!("{shown} isn't an editor's name ({names}) or a link like \"zed://file/{{path}}:{{line}}\""));
    };
    if !EDITOR_SCHEMES.contains(&scheme.as_str()) {
        let list = EDITOR_SCHEMES.iter().map(|s| format!("{s}:")).collect::<Vec<_>>().join(", ");
        return Err(format!("{shown} starts with \"{scheme}:\", which isn't an editor's link; use one of {list}"));
    }
    if v.chars().count() > 300 {
        return Err(format!("{shown} is longer than 300 characters"));
    }
    if v.chars().any(|c| (c as u32) <= 32 || c as u32 == 127 || "\"'<>`\\".contains(c)) {
        return Err(format!("{shown} has a space, quote, angle bracket, backslash or control character, which a link can't"));
    }
    let mut rest = v;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else { break };
        let key = &after[..j];
        if !["path", "line", "column"].contains(&key) {
            return Err(format!("{shown} has {{{key}}}; a link can use {{path}}, {{line}} and {{column}}"));
        }
        rest = &after[j + 1..];
    }
    if !v.contains("{path}") {
        return Err(format!("{shown} needs {{path}} where the file's path goes"));
    }
    Ok(Some(v.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn editors() {
        assert_eq!(editor_template(None), Ok(None));
        assert_eq!(editor_template(Some(&json!("Zed"))), Ok(Some("zed://file/{path}:{line}".into())));
        assert!(editor_template(Some(&json!("javascript:alert(1)//{path}"))).unwrap_err().contains("isn't an editor's link"));
        assert!(editor_template(Some(&json!("subl://open?url={file}"))).unwrap_err().contains("has {file}"));
        assert_eq!(editor_template(Some(&json!("subl://open?url=file://{path}&line={line}"))), Ok(Some("subl://open?url=file://{path}&line={line}".into())));
    }
}
