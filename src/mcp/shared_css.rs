//! Design tokens and fonts as CSS shared by every exported page.
//!
//! A node bound to a token is written as `var(--radius-8)`. When the node's own resolved value
//! (its variable mode) is not the default, it points at a mode variable (`--radius-8--mobile`)
//! instead, so each page stays exact and a token is still changed in one place: `tokens.css`.
use crate::mcp::color::{number, Rgba};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

/// Token name → default value, plus the values of each non-default mode, as CSS text.
#[derive(Default, Clone)]
pub struct TokenTable {
    default: HashMap<String, String>,
    modes: Vec<(String, HashMap<String, String>)>,
}

fn css_value(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => n.as_f64().map(|n| format!("{}px", number(n))),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Colours compare as colours ("#000" = "rgb(0,0,0)"), lengths as numbers.
fn same(a: &str, b: &str) -> bool {
    if let (Ok(x), Ok(y)) = (Rgba::parse(&json!(a)), Rgba::parse(&json!(b))) { return x.css() == y.css(); }
    match (a.trim_end_matches("px").parse::<f64>(), b.trim_end_matches("px").parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 0.01,
        _ => a == b,
    }
}

impl TokenTable {
    /// From a `get_variables` result: `resolvedTokens` (default modes) and `resolvedTokensByMode`.
    pub fn from_variables(vars: &Value) -> Self {
        let read = |m: &Value| -> HashMap<String, String> {
            m.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), css_value(v)?))).collect()
        };
        let default = read(&vars["resolvedTokens"]);
        let modes = vars["resolvedTokensByMode"].as_object().into_iter().flatten().map(|(name, m)| (name.clone(), read(m))).collect();
        TokenTable { default, modes }
    }
}

thread_local! {
    static TABLE: RefCell<Option<TokenTable>> = const { RefCell::new(None) };
    static USED: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
}

/// Run `f` with `table` active; returns its result and every variable it referenced.
pub fn with_tokens<R>(table: Option<TokenTable>, f: impl FnOnce() -> R) -> (R, BTreeMap<String, String>) {
    TABLE.with(|t| *t.borrow_mut() = table);
    USED.with(|u| u.borrow_mut().clear());
    let out = f();
    TABLE.with(|t| *t.borrow_mut() = None);
    (out, USED.with(|u| std::mem::take(&mut *u.borrow_mut())))
}

/// `var(--token)` for a node bound to `token` whose own resolved value is `literal`;
/// None when there is no table or no mode of the token has that value (the literal stays).
pub fn token_var(token: &str, literal: &str) -> Option<String> {
    let name = crate::mcp::tokens::sanitize_token_name(token);
    if name.is_empty() { return None; }
    TABLE.with(|t| {
        let table = t.borrow();
        let table = table.as_ref()?;
        let default = table.default.get(token)?;
        let record = |var: &str, value: &str| USED.with(|u| { u.borrow_mut().insert(var.to_string(), value.to_string()); });
        if same(default, literal) {
            record(&format!("--{name}"), default);
            return Some(format!("var(--{name})"));
        }
        let (mode, value) = table.modes.iter().find_map(|(m, vals)| vals.get(token).filter(|v| same(v, literal)).map(|v| (m, v)))?;
        let var = format!("--{name}--{}", crate::mcp::tokens::sanitize_token_name(mode));
        record(&format!("--{name}"), default);
        record(&var, value);
        Some(format!("var({var})"))
    })
}

fn parse_lines(css: &str, key: impl Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
    css.lines().filter_map(|l| { let l = l.trim(); key(l).map(|k| (k, l.to_string())) }).collect()
}

/// `tokens.css` merged with earlier exports: one `:root` block, one line per variable.
pub fn merge_tokens(existing: &str, vars: &BTreeMap<String, String>) -> String {
    let mut all = parse_lines(existing, |l| l.strip_prefix("--").and_then(|r| r.split_once(':')).map(|(k, _)| k.to_string()));
    for (k, v) in vars { all.insert(k.trim_start_matches("--").to_string(), format!("--{}:{v};", k.trim_start_matches("--"))); }
    format!(":root{{\n{}\n}}\n", all.values().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"))
}

/// `fonts.css` merged with earlier exports: one rule per font class.
pub fn merge_fonts(existing: &str, rules: &BTreeMap<String, String>) -> String {
    let mut all = parse_lines(existing, |l| l.strip_prefix('.').and_then(|r| r.split_once('{')).map(|(k, _)| k.to_string()));
    for (class, rule) in rules { all.insert(class.clone(), rule.clone()); }
    all.values().map(|r| format!("{r}\n")).collect()
}

/// A path from directory `from` to `to` (both absolute), for a relative href.
pub fn relative(from: &std::path::Path, to: &std::path::Path) -> String {
    let (f, t): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let parts: Vec<String> = std::iter::repeat_n("..".to_string(), f.len() - common)
        .chain(t[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned())).collect();
    parts.join("/")
}

/// Short stable name for an asset's bytes (FNV-1a), so identical artwork is stored once.
pub fn content_name(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> TokenTable {
        TokenTable::from_variables(&json!({
            "resolvedTokens": {"radius-8": 8, "Text/Brand/Primary": "#000000"},
            "resolvedTokensByMode": {"Mobile": {"radius-8": 6}, "Mode 1": {"Text/Brand/Primary": "#000000"}}
        }))
    }

    #[test]
    fn mode_values_point_at_mode_variables_and_default_at_the_token() {
        let ((a, b, c, d), used) = with_tokens(Some(table()), || (
            token_var("radius-8", "8px"), token_var("radius-8", "6px"), token_var("radius-8", "7px"), token_var("Text/Brand/Primary", "rgb(0, 0, 0)")));
        assert_eq!((a.as_deref(), b.as_deref(), c, d.as_deref()), (Some("var(--radius-8)"), Some("var(--radius-8--mobile)"), None, Some("var(--text-brand-primary)")));
        assert_eq!(used.get("--radius-8--mobile").map(String::as_str), Some("6px"));
        assert_eq!(used.get("--text-brand-primary").map(String::as_str), Some("#000000"));
        assert!(with_tokens(None, || token_var("radius-8", "8px")).0.is_none());
    }

    #[test]
    fn shared_files_accumulate_across_exports() {
        let one = merge_tokens("", &BTreeMap::from([("--a".to_string(), "1px".to_string())]));
        let two = merge_tokens(&one, &BTreeMap::from([("--b".to_string(), "2px".to_string()), ("--a".to_string(), "3px".to_string())]));
        assert_eq!(two, ":root{\n  --a:3px;\n  --b:2px;\n}\n");
        let f = merge_fonts(".ff-a{x}\n", &BTreeMap::from([("ff-b".to_string(), ".ff-b{y}".to_string())]));
        assert_eq!(f, ".ff-a{x}\n.ff-b{y}\n");
        assert_eq!(relative(std::path::Path::new("/o/sec/a"), std::path::Path::new("/o")), "../..");
        assert_eq!(relative(std::path::Path::new("/o"), std::path::Path::new("/o/assets")), "assets");
    }
}
