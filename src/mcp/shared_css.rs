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
    /// font class -> family, recorded while a page is generated; None outside `with_tokens`.
    static FONTS: RefCell<Option<BTreeMap<String, String>>> = const { RefCell::new(None) };
}

/// Run `f` with `table` active; returns its result, every variable it referenced and every font
/// family it used (class -> family).
pub fn with_tokens<R>(table: Option<TokenTable>, f: impl FnOnce() -> R) -> (R, BTreeMap<String, String>, BTreeMap<String, String>) {
    TABLE.with(|t| *t.borrow_mut() = table);
    USED.with(|u| u.borrow_mut().clear());
    FONTS.with(|c| *c.borrow_mut() = Some(BTreeMap::new()));
    let out = f();
    TABLE.with(|t| *t.borrow_mut() = None);
    let fonts = FONTS.with(|c| c.borrow_mut().take()).unwrap_or_default();
    (out, USED.with(|u| std::mem::take(&mut *u.borrow_mut())), fonts)
}

/// Keep only characters that cannot break out of a CSS string or an HTML `<style>` block.
fn css_string(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\'' | '"' | '\\' | '<' | '>' | '{' | '}' | ';' | '\n' | '\r') && !c.is_control()).collect()
}

/// The `ff-<slug>` class for a font family while a page is being generated (None outside, where
/// the caller falls back to a Tailwind `font-[..]` class). Two families with the same slug get
/// distinct classes.
pub fn font_class(family: &str) -> Option<String> {
    let family = css_string(family);
    let family = family.trim();
    if family.is_empty() { return None; }
    let slug: String = family.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect::<String>()
        .split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    // Non-ASCII letters are not safe in a class selector everywhere; keep the class ASCII.
    let ascii: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    FONTS.with(|c| {
        let mut fonts = c.borrow_mut();
        let fonts = fonts.as_mut()?;
        let base = format!("ff-{}", if ascii.is_empty() { "font".to_string() } else { ascii });
        let class = match fonts.get(&base) {
            Some(existing) if existing != family => format!("{base}-{}", &content_name(family.as_bytes())[..6]),
            _ => base,
        };
        fonts.insert(class.clone(), family.to_string());
        Some(class)
    })
}

/// The CSS rule for a font class: the family, then fallbacks.
pub fn font_rule(class: &str, family: &str) -> String {
    format!(".{class}{{font-family:'{}',-apple-system,BlinkMacSystemFont,'Segoe UI',Inter,Helvetica,Arial,sans-serif}}", css_string(family))
}

/// Percent-encode a relative file path for an `href`, `src` or CSS `url('..')` (keeps `/`, `.`, `-`, `_`, `~`).
pub fn url_encode(path: &str) -> String {
    path.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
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

/// `tokens.css` merged with earlier exports: one `:root` block, one line per variable. Also returns
/// the variables whose value changed from the earlier file, so a re-export never silently
/// restyles pages exported before.
pub fn merge_tokens(existing: &str, vars: &BTreeMap<String, String>) -> (String, Vec<String>) {
    let mut all = parse_lines(existing, |l| l.strip_prefix("--").and_then(|r| r.split_once(':')).map(|(k, _)| k.to_string()));
    let mut changed = Vec::new();
    for (k, v) in vars {
        let name = k.trim_start_matches("--").to_string();
        let line = format!("--{name}:{v};");
        if all.get(&name).is_some_and(|old| *old != line) { changed.push(format!("--{name}: {} -> {v}", all[&name].split_once(':').map_or("", |(_, o)| o.trim_end_matches(';')))); }
        all.insert(name, line);
    }
    (format!(":root{{\n{}\n}}\n", all.values().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")), changed)
}

/// `fonts.css` merged with earlier exports: one rule per font class.
pub fn merge_fonts(existing: &str, rules: &BTreeMap<String, String>) -> String {
    let mut all = parse_lines(existing, |l| l.strip_prefix('.').and_then(|r| r.split_once('{')).map(|(k, _)| k.to_string()));
    for (class, rule) in rules { all.insert(class.clone(), rule.clone()); }
    all.values().map(|r| format!("{r}\n")).collect()
}

/// A path from directory `from` to `to` (both absolute, symlinks already resolved), for a relative
/// href; None when they share no root (different drives), where no relative path exists.
pub fn relative(from: &std::path::Path, to: &std::path::Path) -> Option<String> {
    let (f, t): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    if common == 0 { return None; }
    let parts: Vec<String> = std::iter::repeat_n("..".to_string(), f.len() - common)
        .chain(t[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned())).collect();
    Some(parts.join("/"))
}

/// Stable name for an asset's bytes (two independent 64-bit FNV-1a hashes), so identical artwork is
/// stored once; the caller still compares bytes before reusing an existing file.
pub fn content_name(bytes: &[u8]) -> String {
    let fnv = |seed: u64| bytes.iter().fold(seed, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    format!("{:016x}{:016x}", fnv(0xcbf29ce484222325), fnv(0x84222325cbf29ce4 ^ bytes.len() as u64))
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
        let ((a, b, c, d), used, _) = with_tokens(Some(table()), || (
            token_var("radius-8", "8px"), token_var("radius-8", "6px"), token_var("radius-8", "7px"), token_var("Text/Brand/Primary", "rgb(0, 0, 0)")));
        assert_eq!((a.as_deref(), b.as_deref(), c, d.as_deref()), (Some("var(--radius-8)"), Some("var(--radius-8--mobile)"), None, Some("var(--text-brand-primary)")));
        assert_eq!(used.get("--radius-8--mobile").map(String::as_str), Some("6px"));
        assert_eq!(used.get("--text-brand-primary").map(String::as_str), Some("#000000"));
        assert!(with_tokens(None, || token_var("radius-8", "8px")).0.is_none());
    }

    #[test]
    fn shared_files_accumulate_across_exports() {
        let (one, none) = merge_tokens("", &BTreeMap::from([("--a".to_string(), "1px".to_string())]));
        let (two, changed) = merge_tokens(&one, &BTreeMap::from([("--b".to_string(), "2px".to_string()), ("--a".to_string(), "3px".to_string())]));
        assert_eq!(two, ":root{\n  --a:3px;\n  --b:2px;\n}\n");
        assert!(none.is_empty() && changed == vec!["--a: 1px -> 3px".to_string()], "{changed:?}");
        let f = merge_fonts(".ff-a{x}\n", &BTreeMap::from([("ff-b".to_string(), ".ff-b{y}".to_string())]));
        assert_eq!(f, ".ff-a{x}\n.ff-b{y}\n");
        assert_eq!(relative(std::path::Path::new("/o/sec/a"), std::path::Path::new("/o")).as_deref(), Some("../.."));
        assert_eq!(relative(std::path::Path::new("/o"), std::path::Path::new("/o/assets")).as_deref(), Some("assets"));
        assert_eq!(url_encode("../my dir/a(1)#x'.png"), "../my%20dir/a%281%29%23x%27.png");
    }

    #[test]
    fn font_classes_are_safe_and_distinct() {
        let ((a, b, c, d), _, fonts) = with_tokens(None, || (font_class("Avenir Next LT Pro"), font_class("Foo Bar"), font_class("Foo-Bar"), font_class("X</style><script>1</script>")));
        assert_eq!(a.as_deref(), Some("ff-avenir-next-lt-pro"));
        assert_ne!(b, c, "same slug, different families");
        let d = d.unwrap();
        assert!(d.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'), "{d}");
        assert!(!fonts.values().any(|f| f.contains('<') || f.contains('>')), "{fonts:?}");
        assert!(!font_rule("ff-x", "A';}</style>").contains('<') && font_class("A").is_none());
    }
}
