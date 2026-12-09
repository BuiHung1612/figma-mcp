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

/// Clears the thread-local page state when `with_tokens` ends, also when `f` panics.
struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        TABLE.with(|t| if let Ok(mut t) = t.try_borrow_mut() { *t = None; });
        USED.with(|u| if let Ok(mut u) = u.try_borrow_mut() { u.clear(); });
        FONTS.with(|c| if let Ok(mut c) = c.try_borrow_mut() { *c = None; });
    }
}

/// Run `f` with `table` active; returns its result, every variable it referenced and every font
/// family it used (class -> family).
pub fn with_tokens<R>(table: Option<TokenTable>, f: impl FnOnce() -> R) -> (R, BTreeMap<String, String>, BTreeMap<String, String>) {
    let _reset = Reset;
    TABLE.with(|t| *t.borrow_mut() = table);
    USED.with(|u| u.borrow_mut().clear());
    FONTS.with(|c| *c.borrow_mut() = Some(BTreeMap::new()));
    let out = f();
    let fonts = FONTS.with(|c| c.borrow_mut().take()).unwrap_or_default();
    (out, USED.with(|u| std::mem::take(&mut *u.borrow_mut())), fonts)
}

/// Keep only characters that cannot break out of a CSS string or an HTML `<style>` block.
fn css_string(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\'' | '"' | '\\' | '<' | '>' | '{' | '}' | ';' | '\n' | '\r') && !c.is_control()).collect()
}

/// The `ff-<slug>` class for a font family while a page is being generated (None outside, where
/// the caller falls back to a Tailwind `font-[..]` class). The class is the same for the same family
/// on every page (case aside): a plain name (ASCII letters/digits, single spaces) is its own slug;
/// anything else (non-ASCII, punctuation, odd spacing) gets a hash of the family, so two different
/// families never share a class in the shared fonts.css.
pub fn font_class(family: &str) -> Option<String> {
    let family = css_string(family);
    let family = family.trim();
    if family.is_empty() { return None; }
    let lower = family.to_lowercase();
    let plain = lower.split(' ').all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric()));
    let class = if plain { format!("ff-{}", lower.replace(' ', "-")) } else {
        let slug: String = lower.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>()
            .split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
        format!("ff-{}{}", if slug.is_empty() { String::new() } else { format!("{slug}-") }, &content_name(lower.as_bytes())[..8])
    };
    FONTS.with(|c| {
        let mut fonts = c.borrow_mut();
        fonts.as_mut()?.insert(class.clone(), family.to_string());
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

const BEGIN: &str = "/* figma_to_code:begin (generated; edit outside this block) */";
const END: &str = "/* figma_to_code:end */";

/// Splits a shared file into (before, generated lines, after). Without markers an earlier version's
/// file made only of lines the tool wrote (`legacy`) is migrated whole; any other file is kept
/// byte for byte and the block is appended to it.
fn split_block(existing: &str, legacy: impl Fn(&str) -> bool) -> (String, String, String) {
    if let (Some(b), Some(e)) = (existing.find("/* figma_to_code:begin"), existing.find(END)) {
        if b < e {
            let body_start = existing[b..].find('\n').map_or(existing.len(), |i| b + i + 1).min(e);
            let after = e + END.len();
            return (existing[..b].to_string(), existing[body_start..e].to_string(), existing[after..].trim_start_matches('\n').to_string());
        }
    }
    if existing.lines().all(|l| l.trim().is_empty() || legacy(l.trim())) { return (String::new(), existing.to_string(), String::new()); }
    let mut before = existing.to_string();
    if !before.ends_with('\n') { before.push('\n'); }
    (before + "\n", String::new(), String::new())
}

fn join_block(before: String, body: &str, after: String) -> String {
    let after = if after.is_empty() { after } else { format!("\n{after}") };
    format!("{before}{BEGIN}\n{body}{END}\n{after}")
}

/// Custom-property declarations (`--x: v`) anywhere in `css`, any number per line; comments are ignored.
fn declarations(css: &str) -> BTreeMap<String, String> {
    let mut text = String::new();
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        text.push_str(&rest[..i]);
        rest = rest[i..].find("*/").map_or("", |j| &rest[i + j + 2..]);
    }
    text.push_str(rest);
    let mut out = BTreeMap::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if &b[i..i + 2] == b"--" && (i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'\n' | b'\r' | b'{' | b';')) {
            let name_end = i + 2 + text[i + 2..].find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).unwrap_or(text.len() - i - 2);
            let after = text[name_end..].trim_start_matches([' ', '\t']);
            if let Some(value) = after.strip_prefix(':') {
                let end = value.find([';', '}', '\n']).unwrap_or(value.len());
                out.insert(text[i + 2..name_end].to_string(), value[..end].trim().to_string());
                i = text.len() - value.len() + end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `tokens.css` merged with earlier exports: the tool's variables live in one `:root` block between
/// markers, everything else in the file is left untouched. Also returns the variables whose value
/// changed from the earlier file, so a re-export never silently restyles pages exported before.
pub fn merge_tokens(existing: &str, vars: &BTreeMap<String, String>) -> (String, Vec<String>) {
    // Old tool output: `:root{`, `}` and one `--x:v;` per line.
    let legacy = |l: &str| l == ":root{" || l == "}" || (l.starts_with("--") && l.ends_with(';') && declarations(l).len() == 1);
    let (before, body, after) = split_block(existing, legacy);
    // Values already defined: in the block, or (no block yet) anywhere in the file; the tool's
    // value wins by cascade because its block comes last.
    let mut all = declarations(if body.is_empty() { &before } else { &body });
    let mut changed = Vec::new();
    for (k, v) in vars {
        let name = k.trim_start_matches("--").to_string();
        let v = v.trim();
        if let Some(old) = all.get(&name).filter(|old| old.as_str() != v) { changed.push(format!("--{name}: {old} -> {v}")); }
        all.insert(name, v.to_string());
    }
    let lines: String = all.iter().map(|(k, v)| format!("  --{k}:{v};\n")).collect();
    (join_block(before, &format!(":root{{\n{lines}}}\n"), after), changed)
}

/// `fonts.css` merged with earlier exports: one rule per font class, inside the marked block.
pub fn merge_fonts(existing: &str, rules: &BTreeMap<String, String>) -> String {
    let class_of = |l: &str| l.strip_prefix('.').and_then(|r| r.split_once('{')).filter(|_| l.ends_with('}') && l.matches('{').count() == 1).map(|(k, _)| k.to_string());
    let legacy = |l: &str| class_of(l).is_some_and(|k| k.starts_with("ff-"));
    let (before, body, after) = split_block(existing, legacy);
    let mut all: BTreeMap<String, String> = body.lines().filter_map(|l| { let l = l.trim(); class_of(l).map(|k| (k, l.to_string())) }).collect();
    for (class, rule) in rules { all.insert(class.clone(), rule.clone()); }
    join_block(before, &all.values().map(|r| format!("{r}\n")).collect::<String>(), after)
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
        assert!(two.contains(":root{\n  --a:3px;\n  --b:2px;\n}\n") && two.matches(":root").count() == 1, "{two}");
        assert!(none.is_empty() && changed == vec!["--a: 1px -> 3px".to_string()], "{changed:?}");
        let f = merge_fonts(".ff-a{x}\n", &BTreeMap::from([("ff-b".to_string(), ".ff-b{y}".to_string())]));
        assert!(f.contains(".ff-a{x}\n.ff-b{y}\n"), "{f}");
        assert_eq!(relative(std::path::Path::new("/o/sec/a"), std::path::Path::new("/o")).as_deref(), Some("../.."));
        assert_eq!(relative(std::path::Path::new("/o"), std::path::Path::new("/o/assets")).as_deref(), Some("assets"));
        assert_eq!(url_encode("../my dir/a(1)#x'.png"), "../my%20dir/a%281%29%23x%27.png");
    }

    #[test]
    fn font_classes_are_safe_and_distinct() {
        let ((a, b, c, d), _, fonts) = with_tokens(None, || (font_class("Avenir Next LT Pro"), font_class("Foo Bar"), font_class("Foo-Bar"), font_class("X</style><script>1</script>")));
        assert_eq!(a.as_deref(), Some("ff-avenir-next-lt-pro"));
        assert_ne!(b, c, "same slug, different families");
        assert_eq!(b.as_deref(), Some("ff-foo-bar"));
        let d = d.unwrap();
        assert!(d.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'), "{d}");
        assert!(!fonts.values().any(|f| f.contains('<') || f.contains('>')), "{fonts:?}");
        assert!(!font_rule("ff-x", "A';}</style>").contains('<') && font_class("A").is_none());
    }

    #[test]
    fn merge_keeps_hand_edits_and_is_idempotent() {
        let hand = "@font-face{font-family:X;src:url(x.woff2)}\n/* brand */\n:root{--hand:1;--b:2}\n[data-theme=dark]{\n  --c: 3;\n}\n.card{\n  color: red;\n}\n";
        let vars = BTreeMap::from([("--a".to_string(), "1px".to_string())]);
        let (out, changed) = merge_tokens(hand, &vars);
        assert!(out.starts_with(hand) && out.contains("--a:1px;") && changed.is_empty(), "{out}");
        assert_eq!(merge_tokens(&out, &vars).0, out);
        let (again, changed) = merge_tokens(&out.replace("--a:1px;", "--a:1px;\n  --z:9;"),&BTreeMap::from([("--a".to_string(), "2px".to_string())]));
        assert!(again.starts_with(hand) && again.contains("--z:9;") && changed == vec!["--a: 1px -> 2px".to_string()], "{again} {changed:?}");

        let fhand = "@font-face{font-family:X;src:url(x.woff2)}\n.ff-keep{font-family:K}\n.big{\n  a:b\n}\n";
        let rules = BTreeMap::from([("ff-a".to_string(), ".ff-a{y}".to_string())]);
        let f = merge_fonts(fhand, &rules);
        assert!(f.starts_with(fhand) && f.contains(".ff-a{y}\n"), "{f}");
        assert_eq!(merge_fonts(&f, &rules), f);
        assert_eq!(merge_fonts(&f, &BTreeMap::from([("ff-b".to_string(), ".ff-b{z}".to_string())])).matches(".ff-a{y}").count(), 1);
    }

    #[test]
    fn whitespace_only_value_differences_are_not_changes() {
        let vars = BTreeMap::from([("--a".to_string(), "1px".to_string())]);
        assert!(merge_tokens(":root{\n  --a: 1px;\n}\n", &vars).1.is_empty());
        let (blk, _) = merge_tokens("", &vars);
        assert!(merge_tokens(&blk.replace("--a:1px", "--a:  1px "), &vars).1.is_empty());
    }

    #[test]
    fn old_tool_files_migrate_without_duplicates() {
        let (out, changed) = merge_tokens(":root{\n  --a:1px;\n  --b:2px;\n}\n", &BTreeMap::from([("--a".to_string(), "3px".to_string())]));
        assert!(out.contains("--b:2px;") && out.contains("--a:3px;") && !out.contains("--a:1px") && changed.len() == 1, "{out}");
        let f = merge_fonts(".ff-a{x}\n", &BTreeMap::new());
        assert_eq!(f.matches(".ff-a{x}").count(), 1);
    }

    #[test]
    fn font_classes_are_stable_and_never_collide_for_non_ascii() {
        let ((a, b, a2, up, plain), _, fonts) = with_tokens(None, || (font_class("思源黑体"), font_class("微软雅黑"), font_class("思源黑体"), font_class("INTER"), font_class("Inter")));
        assert_ne!(a, b);
        assert_eq!(a, a2);
        assert_eq!(up, plain);
        assert_eq!(fonts.len(), 3);
        // Another page, same family: same class.
        assert_eq!(with_tokens(None, || font_class("微软雅黑")).0, b);
        assert_ne!(with_tokens(None, || font_class("!!!")).0, with_tokens(None, || font_class("???")).0);
    }

    #[test]
    fn with_tokens_state_is_cleared_after_a_panic() {
        let r = std::panic::catch_unwind(|| with_tokens(Some(table()), || { let _ = font_class("A"); panic!("boom") }));
        assert!(r.is_err());
        assert!(token_var("radius-8", "8px").is_none() && font_class("A").is_none());
    }
}
