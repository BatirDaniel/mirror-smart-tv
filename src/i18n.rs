//! Translations for messages the engine shows to people.
//!
//! The English text is the key. Translations live in the same `.lproj` folders the SwiftUI
//! window uses: `<lang>.lproj/Engine.strings` in the app's Resources (or `packaging/i18n/` in a
//! dev build). The window passes its language in `TVCAST_LANG`; without it the CLI stays English.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

fn dirs(lang: &str) -> Vec<PathBuf> {
    let mut v = vec![];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.push(d.join("../Resources").join(format!("{lang}.lproj")));
            v.push(d.join("../../packaging/i18n").join(format!("{lang}.lproj")));
        }
    }
    v
}

/// Parses Apple `.strings` files: `"key" = "value";` with \" \\ \n escapes and comments.
pub fn parse_strings(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let read = |i: &mut usize| -> Option<String> {
        // expects chars[*i] == '"'
        let mut s = String::new();
        *i += 1;
        while *i < chars.len() {
            match chars[*i] {
                '\\' if *i + 1 < chars.len() => {
                    *i += 1;
                    s.push(match chars[*i] {
                        'n' => '\n',
                        't' => '\t',
                        c => c,
                    });
                }
                '"' => {
                    *i += 1;
                    return Some(s);
                }
                c => s.push(c),
            }
            *i += 1;
        }
        None
    };
    let mut key: Option<String> = None;
    while i < chars.len() {
        match chars[i] {
            '/' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            '/' if i + 1 < chars.len() && chars[i + 1] == '/' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '"' => {
                let Some(s) = read(&mut i) else { break };
                match key.take() {
                    None => key = Some(s),
                    Some(k) => {
                        map.insert(k, s);
                    }
                }
            }
            _ => i += 1,
        }
    }
    map
}

/// Engine.strings of `lang` (empty for English or a language without a file).
fn load(lang: &str) -> HashMap<String, String> {
    if lang.is_empty() || lang.starts_with("en") {
        return HashMap::new();
    }
    // "pt-BR" → try "pt-BR", then "pt".
    let mut langs = vec![lang.to_string()];
    if let Some((base, _)) = lang.split_once(['-', '_']) {
        if base != "zh" {
            langs.push(base.to_string());
        }
    }
    for l in langs {
        for d in dirs(&l) {
            if let Ok(t) = std::fs::read_to_string(d.join("Engine.strings")) {
                return parse_strings(&t);
            }
        }
    }
    HashMap::new()
}

fn table() -> &'static RwLock<Arc<HashMap<String, String>>> {
    static T: OnceLock<RwLock<Arc<HashMap<String, String>>>> = OnceLock::new();
    T.get_or_init(|| RwLock::new(Arc::new(load(&std::env::var("TVCAST_LANG").unwrap_or_default()))))
}

/// Switch the engine's language while it runs (the window sends this when the user picks one).
pub fn set_language(lang: &str) {
    *table().write().unwrap() = Arc::new(load(lang));
}

/// Translated text for an English message.
pub fn tr(en: &str) -> String {
    let t = table().read().unwrap().clone();
    t.get(en).cloned().unwrap_or_else(|| en.to_string())
}

/// Translated template with `{}` placeholders filled in order.
pub fn trf(en: &str, args: &[&dyn Display]) -> String {
    let t = tr(en);
    let mut out = String::with_capacity(t.len() + 16);
    let mut it = args.iter();
    let mut rest = t.as_str();
    while let Some(p) = rest.find("{}") {
        out.push_str(&rest[..p]);
        match it.next() {
            Some(a) => out.push_str(&a.to_string()),
            None => out.push_str("{}"),
        }
        rest = &rest[p + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_strings() {
        let m = parse_strings("/* c */\n\"Hello {}\" = \"Salut {}\";\n// x\n\"A \\\"q\\\"\" = \"B\\nC\";\n");
        assert_eq!(m.get("Hello {}").unwrap(), "Salut {}");
        assert_eq!(m.get("A \"q\"").unwrap(), "B\nC");
    }
}
