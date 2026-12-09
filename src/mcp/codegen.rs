use crate::mcp::color::{number, Rgba};
use crate::mcp::shared_css::{font_class, font_rule, token_var, with_tokens, TokenTable};
use crate::mcp::verify::{box4, px};
use serde_json::{json, Value};

/// figma_to_code produces HTML only. "react-tailwind" stays for target=project scaffolding.
pub fn generate_code_from_context(
    context: &Value,
    framework: &str,
    component_name: Option<&str>,
) -> Result<String, String> {
    // get_design_context wraps the tree as {nodeId, name, context, summary}.
    match framework.to_lowercase().as_str() {
        "html" => generate_html_document(context, &Assets::new()),
        "react-tailwind" | "react" => {
            let context = &normalize(context.get("context").unwrap_or(context), None);
            let name = component_name.map(sanitize_component_name).unwrap_or_else(|| sanitize_component_name(context.get("name").and_then(|v| v.as_str()).unwrap_or("Component")));
            Ok(generate_react_tailwind(context, &name))
        }
        _ => Err(format!("Unsupported framework: '{framework}'. figma_to_code supports only 'html'")),
    }
}

/// Fold the plugin's nested shapes into the flat fields the renderers read and
/// record each child's parent flow, so FILL sizing maps to flex-1 or self-stretch.
fn normalize(node: &Value, parent_flow: Option<&str>) -> Value {
    let Some(obj) = node.as_object() else { return node.clone() };
    let flow = match node.pointer("/layout/display").and_then(Value::as_str) {
        Some("grid") => "grid",
        Some(_) if node.pointer("/layout/flexDirection").and_then(Value::as_str) == Some("row") => "row",
        Some(_) => "column",
        None => "none",
    };
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        let v = if k == "children" {
            Value::Array(v.as_array().into_iter().flatten().map(|c| normalize(c, Some(flow))).collect())
        } else {
            v.clone()
        };
        out.insert(k.clone(), v);
    }
    if !out.contains_key("characters") {
        if let Some(t) = node.pointer("/text/content").and_then(Value::as_str) {
            out.insert("characters".into(), t.into());
        }
    }
    if let Some(p) = parent_flow {
        out.insert("_parentFlow".into(), p.into());
    }
    Value::Object(out)
}

pub(crate) fn sanitize_component_name(name: &str) -> String {
    let words: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|f| f.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        })
        .collect();
    match words.chars().next() {
        None => "Component".to_string(),
        // Identifiers cannot start with a digit ("404 Page").
        Some(c) if c.is_ascii_digit() => format!("Figma{words}"),
        Some(_) => words,
    }
}

/// Lowercase words of a layer name, splitting camelCase: "IconButton" → [icon, button].
fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if (!c.is_alphanumeric() || (c.is_uppercase() && prev_lower)) && !cur.is_empty() {
            words.push(std::mem::take(&mut cur).to_lowercase());
        }
        if c.is_alphanumeric() { cur.push(c); }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
    }
    if !cur.is_empty() { words.push(cur.to_lowercase()); }
    words
}

fn name_has(node: &Value, any: &[&str]) -> bool {
    name_words(node["name"].as_str().unwrap_or("")).iter().any(|w| any.contains(&w.as_str()))
}

#[derive(Clone, Copy, PartialEq)]
/// `Html` carries `data-node-id` on every layer, so rendered output can be measured against the spec.
enum Dialect { Jsx, Html }

fn escape_text(s: &str, d: Dialect) -> String {
    match d {
        // A JS string literal keeps braces, angle brackets, quotes and whitespace exact.
        Dialect::Jsx if s.contains(['{', '}', '<', '>', '&', '\n', '"', '\'']) || s.starts_with(' ') || s.ends_with(' ') || s.contains("  ") =>
            format!("{{{}}}", serde_json::to_string(s).unwrap()),
        Dialect::Jsx => s.to_string(),
        Dialect::Html => s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('{', "&#123;").replace(['\n', '\u{2028}', '\u{000b}'], "<br>"),
    }
}

fn node_size(node: &Value) -> (f64, f64) {
    let get = |k: &str| node[k].as_f64().or_else(|| node["size"][k].as_f64()).unwrap_or(0.0);
    (get("width"), get("height"))
}

// ── Tailwind Helpers ─────────────────────────────────────────────────────────

fn px_to_tailwind_spacing(px: f64) -> String {
    const SCALE: [(f64, &str); 22] = [
        (0.0, "0"), (1.0, "px"), (2.0, "0.5"), (4.0, "1"), (6.0, "1.5"), (8.0, "2"), (10.0, "2.5"), (12.0, "3"),
        (14.0, "3.5"), (16.0, "4"), (20.0, "5"), (24.0, "6"), (28.0, "7"), (32.0, "8"), (36.0, "9"), (40.0, "10"),
        (44.0, "11"), (48.0, "12"), (56.0, "14"), (64.0, "16"), (80.0, "20"), (96.0, "24"),
    ];
    SCALE.iter().find(|(v, _)| (px - v).abs() < 0.01).map(|(_, c)| c.to_string())
        .unwrap_or_else(|| format!("[{}px]", number(px)))
}

/// Exact Tailwind radius: scale names only on exact matches, otherwise arbitrary
/// values. A radius of at least half the short side renders as a pill.
fn radius_class(r: [f64; 4], width: f64, height: f64) -> Option<String> {
    if r.iter().all(|v| *v <= 0.0) { return None; }
    if r.iter().any(|v| (v - r[0]).abs() > 0.01) {
        return Some(format!("rounded-[{}]", r.map(|v| format!("{}px", number(v))).join("_")));
    }
    let v = r[0];
    let short = width.min(height);
    if v >= 9999.0 || (short > 0.0 && v >= short / 2.0) { return Some("rounded-full".into()); }
    const SCALE: [(f64, &str); 7] = [(2.0, "rounded-sm"), (4.0, "rounded"), (6.0, "rounded-md"), (8.0, "rounded-lg"), (12.0, "rounded-xl"), (16.0, "rounded-2xl"), (24.0, "rounded-3xl")];
    Some(SCALE.iter().find(|(s, _)| (v - s).abs() < 0.01).map(|(_, c)| c.to_string()).unwrap_or_else(|| format!("rounded-[{}px]", number(v))))
}

fn hex_to_tailwind_color(hex_or_var: &str, prefix: &str) -> String {
    let s = hex_or_var.trim();
    if s.starts_with("var(") {
        // The `color:` hint stops Tailwind reading text-[var(..)] as a font size.
        return format!("{}-[color:{}]", prefix, s);
    }
    let canonical = Rgba::parse(&json!(s)).map(|c| c.css()).unwrap_or_else(|_| s.to_string());
    let lower = canonical.to_lowercase();
    if lower.starts_with("rgba(") {
        let clean = lower.replace(' ', "");
        for (rgb, name) in [("rgba(0,0,0,", "black"), ("rgba(255,255,255,", "white")] {
            if let Some(alpha) = clean.strip_prefix(rgb).and_then(|a| a.strip_suffix(')')).and_then(|a| a.parse::<f64>().ok()) {
                return format!("{}-{}/{}", prefix, name, number(alpha * 100.0));
            }
        }
        return format!("{}-[{}]", prefix, clean);
    }
    match lower.as_str() {
        "#ffffff" | "#fff" => format!("{}-white", prefix),
        "#000000" | "#000" => format!("{}-black", prefix),
        _ => format!("{}-[{}]", prefix, canonical.replace(' ', "_")),
    }
}

fn color_with_opacity(color: &str, prefix: &str, opacity: Option<f64>) -> String {
    match opacity {
        Some(op) if (0.0..1.0).contains(&op) && Rgba::parse(&json!(color)).is_ok_and(|c| c.0[3] >= 1.0) =>
            format!("{}/{}", hex_to_tailwind_color(color, prefix), number(op * 100.0)),
        _ => hex_to_tailwind_color(color, prefix),
    }
}

fn padding_classes(pad: [f64; 4], token: Option<&str>, classes: &mut Vec<String>) {
    let [top, right, bottom, left] = pad;
    if (top - bottom).abs() < 0.01 && (left - right).abs() < 0.01 {
        if (top - left).abs() < 0.01 {
            // One token for the node is only trustworthy when all four sides share a value.
            let var = token.filter(|_| top > 0.0).and_then(|t| token_var(t, &format!("{}px", number(top))));
            if let Some(var) = var { classes.push(format!("p-[{var}]")); }
            else if top > 0.0 { classes.push(format!("p-{}", px_to_tailwind_spacing(top))); }
        } else {
            if top > 0.0 { classes.push(format!("py-{}", px_to_tailwind_spacing(top))); }
            if left > 0.0 { classes.push(format!("px-{}", px_to_tailwind_spacing(left))); }
        }
    } else {
        for (side, v) in [("t", top), ("r", right), ("b", bottom), ("l", left)] {
            if v > 0.0 { classes.push(format!("p{side}-{}", px_to_tailwind_spacing(v))); }
        }
    }
}

fn layout_classes(layout: &Value, gap_token: Option<&str>, padding_token: Option<&str>, classes: &mut Vec<String>) {
    let gap_class = |prefix: &str, v: &Value| px(v).filter(|g| *g > 0.0).map(|g| {
        // The gap token binds itemSpacing only, never the wrap row gap.
        let var = gap_token.filter(|_| prefix != "gap-y").and_then(|t| token_var(t, &format!("{}px", number(g))));
        match var { Some(var) => format!("{prefix}-[{var}]"), None => format!("{prefix}-{}", px_to_tailwind_spacing(g)) }
    });
    if layout["display"] == "grid" {
        classes.push("grid".into());
        for (key, prefix) in [("columns", "grid-cols"), ("rows", "grid-rows")] {
            if let Some(n) = layout[key].as_u64() {
                classes.push(if n <= 12 { format!("{prefix}-{n}") } else { format!("{prefix}-[repeat({n},minmax(0,1fr))]") });
            }
        }
        classes.extend(gap_class("gap-x", &layout["columnGap"]));
        classes.extend(gap_class("gap-y", &layout["rowGap"]));
    } else {
        classes.push("flex".into());
        classes.push(if layout["flexDirection"] == "column" { "flex-col" } else { "flex-row" }.into());
        let wraps = layout["wrap"] == "wrap" || layout["layoutWrap"] == "WRAP" || layout["wrap"] == true;
        if wraps { classes.push("flex-wrap".into()); }
        match (gap_class("gap-x", &layout["gap"]), wraps.then(|| gap_class("gap-y", &layout["rowGap"])).flatten()) {
            (Some(x), Some(y)) => { classes.push(x); classes.push(y); }
            (Some(_), None) => classes.extend(gap_class("gap", &layout["gap"])),
            (None, Some(y)) => classes.push(y),
            (None, None) => {}
        }
        if let Some(items) = layout["alignItems"].as_str() {
            match items {
                "center" => classes.push("items-center".into()),
                "flex-start" => classes.push("items-start".into()),
                "flex-end" => classes.push("items-end".into()),
                "stretch" => classes.push("items-stretch".into()),
                "baseline" => classes.push("items-baseline".into()),
                _ => {}
            }
        }
        if let Some(justify) = layout["justifyContent"].as_str() {
            match justify {
                "center" => classes.push("justify-center".into()),
                "flex-start" => classes.push("justify-start".into()),
                "flex-end" => classes.push("justify-end".into()),
                "space-between" => classes.push("justify-between".into()),
                _ => {}
            }
        }
    }
    if let Some(pad) = layout.get("padding").and_then(box4) { padding_classes(pad, padding_token, classes); }
}

const LEAF_SHAPES: [&str; 8] = ["VECTOR", "RECTANGLE", "ELLIPSE", "LINE", "STAR", "POLYGON", "BOOLEAN_OPERATION", "IMAGE"];

/// How a node is sized inside its parent: FIXED → exact px, FILL → flex-1 on the
/// parent's main axis / self-stretch on the cross axis, HUG → intrinsic. FIXED and
/// HUG never shrink on the main axis.
fn sizing_classes(node: &Value, classes: &mut Vec<String>) {
    let (w, h) = node_size(node);
    let parent = node["_parentFlow"].as_str();
    let flex_parent = matches!(parent, Some("row" | "column"));
    let node_type = node["type"].as_str().unwrap_or("");
    let explicit_box = LEAF_SHAPES.contains(&node_type)
        || node["position"]["type"] == "absolute"
        // Frames without auto-layout hold absolutely positioned children.
        || (node.get("layout").is_none() && node["children"].as_array().is_some_and(|c| !c.is_empty()));
    let sizing = node.get("sizing");
    for (axis, size, prefix) in [("horizontal", w, "w"), ("vertical", h, "h")] {
        let main = matches!((axis, parent), ("horizontal", Some("row")) | ("vertical", Some("column")));
        match sizing.and_then(|s| s[axis].as_str()) {
            Some("FILL") if flex_parent && main => {
                classes.push("flex-1".into());
                classes.push(format!("min-{prefix}-0"));
            }
            Some("FILL") if flex_parent => classes.push("self-stretch".into()),
            Some("FILL") => classes.push(format!("{prefix}-full")),
            Some(fixed_or_hug) => {
                if fixed_or_hug == "FIXED" && size > 0.0 { classes.push(format!("{prefix}-[{}px]", number(size))); }
                // Figma never shrinks FIXED/HUG children on the main axis; CSS flex items shrink by default.
                if flex_parent && main { classes.push("shrink-0".into()); }
            }
            None if explicit_box && size > 0.0 => classes.push(format!("{prefix}-[{}px]", number(size))),
            None => {}
        }
    }
    if sizing.is_none() {
        if node["layoutGrow"].as_f64().is_some_and(|g| g > 0.0) { classes.push("flex-1".into()); }
        if node["layoutAlign"] == "STRETCH" { classes.push("self-stretch".into()); }
    }
    let limits = node.get("constraints").unwrap_or(node);
    for (key, prefix) in [("minWidth", "min-w"), ("maxWidth", "max-w"), ("minHeight", "min-h"), ("maxHeight", "max-h")] {
        if let Some(v) = limits[key].as_f64().filter(|v| *v > 0.0) {
            classes.push(format!("{prefix}-[{}px]", number(v)));
        }
    }
}

/// Returns per-side strokes as box-shadow layers so the caller can merge them with effect shadows.
fn stroke_classes(node: &Value, classes: &mut Vec<String>) -> Option<String> {
    let stroke = node.get("stroke")?;
    let color = stroke.as_str().or_else(|| stroke["color"].as_str())?;
    let opacity = stroke["opacity"].as_f64().or_else(|| node["strokeOpacity"].as_f64());
    let weight = &stroke["weight"];
    let sides = weight.as_object().map(|_| box4(weight)).unwrap_or(None);
    let uniform = weight.as_f64().unwrap_or(1.0);
    let dashed = stroke["dashed"] == true;
    // A LINE's stroke is the line itself: one edge, as thick as the stroke.
    if node["type"] == "LINE" && sides.is_none() {
        if uniform <= 0.0 { return None; }
        classes.push(if (uniform - 1.0).abs() < 0.01 { "border-t".into() } else { format!("border-t-[{}px]", number(uniform)) });
        if dashed { classes.push("border-dashed".into()); }
        classes.push(color_with_opacity(color, "border", opacity));
        return None;
    }
    // Figma strokes never take layout space; a CSS border does, an outline doesn't.
    // The offset places it inside (default), centered or outside the edge.
    if sides.is_none() {
        if uniform <= 0.0 { return None; }
        classes.push(if (uniform - 1.0).abs() < 0.01 { "outline".into() } else { format!("outline outline-[{}px]", number(uniform)) });
        let offset = match stroke["align"].as_str() { Some("OUTSIDE") => 0.0, Some("CENTER") => -uniform / 2.0, _ => -uniform };
        if offset != 0.0 { classes.push(format!("outline-offset-[{}px]", number(offset))); }
        if dashed { classes.push("outline-dashed".into()); }
        classes.push(color_with_opacity(color, "outline", opacity));
        return None;
    }
    let sides = sides.unwrap_or_default();
    // Per-side solid strokes become box-shadow layers (no layout space): inset for
    // INSIDE/CENTER, outward for OUTSIDE. Dashed strokes, or a token color that
    // needs opacity, keep borders.
    let shadow_color = match (Rgba::parse(&json!(color)), opacity) {
        (Ok(c), Some(op)) => c.with_opacity(op.clamp(0.0, 1.0)).ok().map(|c| c.css()),
        (Ok(c), None) => Some(c.css()),
        (Err(_), None) => Some(color.to_string()),
        (Err(_), Some(_)) => None,
    };
    if let (false, Some(c)) = (dashed, shadow_color) {
        let outward = stroke["align"] == "OUTSIDE";
        let layers: Vec<String> = sides.iter().zip([(0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0)])
            .filter(|(v, _)| **v > 0.0)
            .map(|(v, (x, y))| {
                let (x, y) = if outward { (-x * v, -y * v) } else { (x * v, y * v) };
                format!("{}{}px {}px 0 0 {c}", if outward { "" } else { "inset " }, number(x), number(y))
            })
            .collect();
        return (!layers.is_empty()).then(|| layers.join(", "));
    }
    for (side, v) in ["t", "r", "b", "l"].iter().zip(sides) {
        if v > 0.0 { classes.push(if (v - 1.0).abs() < 0.01 { format!("border-{side}") } else { format!("border-{side}-[{}px]", number(v)) }); }
    }
    if dashed { classes.push("border-dashed".into()); }
    classes.push(color_with_opacity(color, "border", opacity));
    None
}

fn line_height_px(typo: &Value) -> Option<f64> {
    match &typo["lineHeight"] {
        Value::String(s) if s.ends_with('%') => Some(s.trim_end_matches('%').parse::<f64>().ok()? / 100.0 * px(&typo["fontSize"])?),
        v => px(v),
    }
}

fn typography_classes(node: &Value, typo: &Value, classes: &mut Vec<String>) {
    // Figma bullets hang in the text box's own indent, which counts toward its width.
    // ponytail: 1.5em indent calibrated on Lato 16px samples; ORDERED numbers are not rendered (the spec has no counter value).
    if typo["listType"] == "UNORDERED" || node["listType"] == "UNORDERED" {
        classes.extend(["block", "pl-[1.5em]", "-indent-[1.5em]", "before:content-['•']", "before:inline-block", "before:w-[1.5em]", "before:indent-0"].map(String::from));
    }
    if let Some(size) = typo.get("fontSize").and_then(px) {
        classes.push(format!("text-[{}px]", number(size)));
    }
    if let Some(family) = typo["fontFamily"].as_str().filter(|f| !f.is_empty()) {
        // HTML pages get a safe `ff-<slug>` class with a fallback stack; other output a Tailwind arbitrary value.
        classes.push(font_class(family).unwrap_or_else(|| format!("font-['{}']", family.replace(['\'', '"'], "").replace(' ', "_"))));
    }
    let style = typo["fontWeight"].as_str().unwrap_or("").to_lowercase().replace([' ', '-'], "");
    if style.contains("italic") { classes.push("italic".into()); }
    let weight = typo["fontWeightNumeric"].as_f64().or_else(|| typo["fontWeight"].as_f64()).map(|w| (w as i64).to_string())
        .unwrap_or_else(|| style.replace("italic", ""));
    match weight.as_str() {
        "thin" | "100" => classes.push("font-thin".into()),
        "extralight" | "ultralight" | "200" => classes.push("font-extralight".into()),
        "light" | "300" => classes.push("font-light".into()),
        "regular" | "normal" | "400" | "" if typo.get("fontWeight").is_some_and(|v| !v.is_null()) => classes.push("font-normal".into()),
        "medium" | "500" => classes.push("font-medium".into()),
        "semibold" | "demibold" | "600" => classes.push("font-semibold".into()),
        "bold" | "700" => classes.push("font-bold".into()),
        "extrabold" | "ultrabold" | "800" => classes.push("font-extrabold".into()),
        "black" | "heavy" | "900" => classes.push("font-black".into()),
        w if w.parse::<u16>().is_ok_and(|w| (1..=1000).contains(&w)) => classes.push(format!("font-[{w}]")),
        _ => {}
    }
    // Figma rounds a fractional line box (14px × 125% = 17.5 → 18); a single-line text takes its real height.
    let box_height = node["size"]["height"].as_f64()
        .filter(|h| line_height_px(typo).is_some_and(|lh| lh.fract() != 0.0 && (h - lh).abs() < 1.0));
    match &typo["lineHeight"] {
        _ if box_height.is_some() => classes.push(format!("leading-[{}px]", number(box_height.unwrap()))),
        Value::String(s) if s.ends_with('%') => {
            if let Ok(p) = s.trim_end_matches('%').parse::<f64>() { classes.push(format!("leading-[{}]", number(p / 100.0))); }
        }
        v => if let Some(lh) = px(v) { classes.push(format!("leading-[{}px]", number(lh))); },
    }
    if let Some(ls) = typo.get("letterSpacing").and_then(px).filter(|v| *v != 0.0) {
        classes.push(format!("tracking-[{}px]", number(ls)));
    }
    match typo["align"].as_str() {
        Some("center") => classes.push("text-center".into()),
        Some("right") => classes.push("text-right".into()),
        Some("justified") => classes.push("text-justify".into()),
        _ => {}
    }
    match typo["textCase"].as_str().or_else(|| typo["textTransform"].as_str()) {
        Some("UPPER" | "uppercase") => classes.push("uppercase".into()),
        Some("LOWER" | "lowercase") => classes.push("lowercase".into()),
        Some("TITLE" | "capitalize") => classes.push("capitalize".into()),
        _ => {}
    }
    match typo["textDecoration"].as_str() {
        Some("UNDERLINE") => classes.push("underline".into()),
        Some("STRIKETHROUGH") => classes.push("line-through".into()),
        _ => {}
    }
    match typo["truncate"].as_u64() {
        Some(1) => classes.push("truncate".into()),
        Some(n) if n > 1 => classes.push(format!("line-clamp-{n}")),
        _ => {}
    }
    let nowrap = typo["autoResize"] == "WIDTH_AND_HEIGHT";
    let multiline = node["characters"].as_str().is_some_and(|c| c.contains('\n'));
    match (nowrap, multiline) {
        (true, true) => classes.push("whitespace-pre".into()),
        (true, false) => classes.push("whitespace-nowrap".into()),
        (false, true) => classes.push("whitespace-pre-line".into()),
        _ => {}
    }
}

fn node_to_tailwind_classes(node: &Value) -> Vec<String> {
    let mut classes = Vec::new();
    let node_type = node["type"].as_str().unwrap_or("");
    let (width, height) = node_size(node);
    let children = node["children"].as_array();

    if let Some(pos) = node.get("position").filter(|p| p["type"] == "absolute") {
        classes.push("absolute".into());
        classes.push(format!("left-[{}px]", number(pos["x"].as_f64().unwrap_or(0.0))));
        classes.push(format!("top-[{}px]", number(pos["y"].as_f64().unwrap_or(0.0))));
    }
    // `absolute` already is a containing block, and Tailwind emits `.relative` after `.absolute`,
    // so adding both would pull the layer back into the flow.
    if !classes.iter().any(|c| c == "absolute") && children.is_some_and(|c| c.iter().any(|c| c["position"]["type"] == "absolute")) {
        classes.push("relative".into());
    }
    if let Some(layout) = node.get("layout") { layout_classes(layout, node["gapToken"].as_str(), node["paddingToken"].as_str(), &mut classes); }
    sizing_classes(node, &mut classes);

    if let Some(op) = node["opacity"].as_f64().filter(|o| *o < 1.0) {
        classes.push(format!("opacity-[{}]", number(op)));
    }
    if let Some(mode) = node["blendMode"].as_str() {
        let css = mode.to_lowercase().replace('_', "-");
        const BLENDS: [&str; 15] = ["multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light", "soft-light", "difference", "exclusion", "hue", "saturation", "color", "luminosity"];
        if BLENDS.contains(&css.as_str()) { classes.push(format!("mix-blend-{css}")); }
    }
    if node["clipsContent"] == true || children.is_some_and(|c| c.iter().any(|c| c["isMask"] == true)) {
        classes.push("overflow-hidden".into());
    }
    if let Some(r) = node["rotation"].as_f64().filter(|r| r.abs() > 0.01) {
        // Figma rotates counter-clockwise around the top-left corner.
        classes.push(format!("origin-top-left rotate-[{}deg]", number(-r)));
    }

    // Fill: a token reference wins; otherwise the exact paint stack.
    let fill = node["fill"].as_str();
    if let Some(fill) = fill {
        let prefix = if node_type == "TEXT" { "text" } else { "bg" };
        classes.push(color_with_opacity(fill, prefix, node["fillOpacity"].as_f64()));
    }
    if node_type != "TEXT" && !fill.is_some_and(|f| f.starts_with("var(")) {
        if let Some(paints) = node.get("paintData").or_else(|| node.get("fills")).and_then(Value::as_array) {
            let (images, others): (Vec<Value>, Vec<Value>) = paints.iter().filter(|p| p["visible"] != false).cloned().partition(|p| p["type"] == "IMAGE");
            if let Ok(Some((property, value))) = crate::mcp::tokens::background_css(&others, width, height) {
                classes.retain(|class| !class.starts_with("bg-"));
                if property == "background-color" { classes.push(hex_to_tailwind_color(&value, "bg")); }
                else { classes.push(format!("[background:{}]", value.replace(' ', "_"))); }
            }
            if let Some(img) = images.last() {
                classes.push(match img["scaleMode"].as_str() {
                    Some("FIT") => "bg-contain bg-center bg-no-repeat",
                    Some("TILE") => "bg-repeat",
                    _ => "bg-cover bg-center",
                }.into());
            }
        }
    }

    let mut stroke_shadow = stroke_classes(node, &mut classes);

    if let Some(r) = node.get("borderRadius").and_then(box4) {
        let r = if node_type == "ELLIPSE" { [9999.0; 4] } else { r };
        let class = radius_class(r, width, height);
        // A uniform radius bound to a token follows it (and its mode); pills and mixed corners stay literal.
        let var = node["radiusToken"].as_str().filter(|_| node_type != "ELLIPSE" && r.iter().all(|v| (v - r[0]).abs() < 0.01) && class.as_deref() != Some("rounded-full"))
            .and_then(|t| token_var(t, &format!("{}px", number(r[0]))));
        classes.extend(var.map(|v| format!("rounded-[{v}]")).or(class));
    } else if node_type == "ELLIPSE" {
        classes.push("rounded-full".into());
    }

    // Keep every supported effect; one unsupported effect no longer drops the stack.
    if let Some(effects) = node["effects"].as_array() {
        let supported: Vec<Value> = effects.iter().filter(|e| crate::mcp::tokens::effect_css(std::slice::from_ref(*e)).is_ok()).cloned().collect();
        if let Ok(css) = crate::mcp::tokens::effect_css(&supported) {
            for (property, mut value) in css {
                if property == "box-shadow" {
                    if let Some(strokes) = stroke_shadow.take() { value = format!("{strokes}, {value}"); }
                }
                let value = value.replace(' ', "_");
                classes.push(if property == "box-shadow" { format!("shadow-[{value}]") } else { format!("[{property}:{value}]") });
            }
        }
    }
    if let Some(strokes) = stroke_shadow { classes.push(format!("shadow-[{}]", strokes.replace(' ', "_"))); }

    if let Some(typo) = node.get("typography")
        .or_else(|| node.get("text").filter(|v| v.is_object()))
        .or_else(|| (node_type == "TEXT").then_some(node)) {
        typography_classes(node, typo, &mut classes);
        if fill.is_none() && node_type == "TEXT" {
            if let Some(color) = typo["color"].as_str() { classes.push(hex_to_tailwind_color(color, "text")); }
        }
    }

    classes
}

fn image_attr(node: &Value) -> String {
    node["paintData"].as_array().into_iter().flatten()
        .rfind(|p| p["type"] == "IMAGE" && p["visible"] != false)
        .and_then(|p| p["imageHash"].as_str())
        .map(|h| format!(" data-figma-image=\"{h}\""))
        .unwrap_or_default()
}

fn not_loaded_comment(node: &Value, d: Dialect) -> Option<String> {
    let count = node["childCount"].as_u64().filter(|c| *c > 0)?;
    let id = node["id"].as_str().unwrap_or("");
    let text = format!("{count} children not loaded; read node {id}");
    Some(if d == Dialect::Jsx { format!("{{/* {text} */}}") } else { format!("<!-- {text} -->") })
}

fn text_markup(node: &Value, d: Dialect, fallback: &str) -> String {
    let content = node["characters"].as_str().unwrap_or(fallback);
    let segments = node.pointer("/text/segments").and_then(Value::as_array).filter(|s| s.len() > 1);
    let Some(segments) = segments else { return escape_text(content, d) };
    let attr = if d == Dialect::Jsx { "className" } else { "class" };
    segments.iter().map(|seg| {
        let mut probe = json!({"type": "TEXT", "text": seg});
        // A segment colour that is still a var() would be undefined here; the literal paint is not available per segment.
        if let Some(fill) = seg["fill"].as_str().filter(|f| !f.contains("var(")) { probe["fill"] = json!(fill); }
        let classes = node_to_tailwind_classes(&probe);
        let text = escape_text(seg["text"].as_str().unwrap_or(""), d);
        if classes.is_empty() { text } else { format!("<span {attr}=\"{}\">{text}</span>", classes.join(" ")) }
    }).collect()
}

// ── React + Tailwind Generator ───────────────────────────────────────────────

fn generate_react_tailwind(context: &Value, component_name: &str) -> String {
    // Code generation consumes the original tree, never shared-style references.

    // 2. Infer dynamic interactive states, repeaters, and typescript props interface
    let logic = crate::mcp::state_engine::infer_component_logic(context, component_name);

    let mut jsx_buffer = String::new();
    render_markup(context, &mut jsx_buffer, 2, Dialect::Jsx, &Assets::new());

    let mut state_decls = String::new();
    for st in &logic.states {
        state_decls.push_str(&format!(
            "  const [{}, {}] = React.useState<{}>(Boolean({}));\n",
            st.state_name, st.setter_name, st.state_type, st.default_value
        ));
    }

    let state_block = if state_decls.is_empty() {
        String::new()
    } else {
        format!("\n{}\n", state_decls)
    };

    format!(
        "import React from 'react';\n\n{interface}\n\nexport const {name}: React.FC<{name}Props> = ({{\n  className = '',\n}}) => {{{state_block}  return (\n{jsx}\n  );\n}};\n\nexport default {name};\n",
        interface = logic.props_interface,
        name = component_name,
        state_block = state_block,
        jsx = jsx_buffer
    )
}

fn render_markup(node: &Value, out: &mut String, indent_level: usize, d: Dialect, assets: &Assets) {
    // Mask layers clip their siblings (parent gets overflow-hidden); they don't paint.
    if node["isMask"] == true { return; }
    let indent = "  ".repeat(indent_level);
    let node_type = node.get("type").and_then(|v| v.as_str()).unwrap_or("FRAME");
    let name = node.get("name").and_then(|v| v.as_str()).unwrap_or("");

    let tag = if node_type == "TEXT" {
        if name_has(node, &["h1", "title", "heading", "headline"]) { "h2" } else { "span" }
    } else if node["role"] == "button" || name_has(node, &["button", "btn"]) {
        "button"
    } else {
        "div"
    };

    let mut classes = node_to_tailwind_classes(node);
    // Figma centres a layer that fills its parent up to a max width; CSS would leave it at the start.
    if classes.iter().any(|c| c.starts_with("max-w-[")) {
        if classes.iter().any(|c| c == "self-stretch") { classes.push("w-full".into()); }
        classes.push("mx-auto".into());
    }
    // `outline` alone is 1px only in Tailwind 4; the CDN (v3) falls back to the browser's 3px.
    if classes.iter().any(|c| c == "outline") && !classes.iter().any(|c| c.starts_with("outline-[") && c.ends_with("px]")) {
        classes.push("outline-1".into());
    }
    let attr = if d == Dialect::Jsx { "className" } else { "class" };
    // Icons, logos and image fills are the real exported SVG / PNG, never a coloured box.
    let has_children = node["children"].as_array().is_some_and(|c| !c.is_empty());
    let asset = node["id"].as_str().and_then(|id| assets.get(id));
    // An image under children is a background: the layer keeps its children and carries the image,
    // layered with its gradients in paint order in ONE `background:` (a second declaration, or an
    // inline background-image, would replace the class gradient).
    let mut fill_style = String::new();
    if let Some(Asset::Image(uri)) = asset {
        classes.retain(|c| !(c.starts_with("bg-cover") || c.starts_with("bg-contain") || c.starts_with("bg-repeat") || c.starts_with("[background:")));
        // A childless layer is its rendered picture (everything already in it); otherwise the original image.
        let layers = if has_children { background_layers(node, uri) } else { image_layer(&Value::Null, uri) };
        fill_style = format!(" style=\"background:{layers}\"");
    }
    let data_id = match (d, node["id"].as_str()) {
        (Dialect::Html, Some(id)) => format!(" data-node-id=\"{}\"", escape_text(id, d).replace('"', "&quot;")),
        _ => String::new(),
    };
    if let Some(asset) = asset.filter(|a| !has_children || !matches!(a, Asset::Image(_))) {
        let indent = "  ".repeat(indent_level);
        match asset {
            Asset::Svg(_) | Asset::SvgFile(_) => {
                classes.retain(|c| !c.starts_with("bg-") && !c.starts_with("[background:"));
                // A hugging box has no w/h class; pin it to the layer's own size so the svg cannot grow.
                let size = node.get("size");
                for (axis, key) in [("w", "width"), ("h", "height")] {
                    if !classes.iter().any(|c| c.starts_with(&format!("{axis}-"))) {
                        if let Some(v) = size.and_then(|s| s[key].as_f64()) { classes.push(format!("{axis}-[{}px] shrink-0", number(v))); }
                    }
                }
                classes.push("[&>svg]:block [&>svg]:w-full [&>svg]:h-full".into());
                let inner = match asset { Asset::SvgFile(path) => format!("<img src=\"{path}\" alt=\"\" class=\"block w-full h-full\">"), Asset::Svg(svg) => svg.clone(), Asset::Image(_) => String::new() };
                out.push_str(&format!("{indent}<div {attr}=\"{}\"{data_id}>{inner}</div>\n", classes.join(" ")));
            }
            Asset::Image(_) => {
                out.push_str(&format!("{indent}<div {attr}=\"{}\"{data_id}{fill_style}></div>\n", classes.join(" ")));
            }
        }
        return;
    }
    let class_attr = if classes.is_empty() { String::new() } else { format!(" {attr}=\"{}\"", classes.join(" ")) };
    let attrs = format!("{class_attr}{}{data_id}{fill_style}", image_attr(node));

    if node_type == "TEXT" {
        out.push_str(&format!("{indent}<{tag}{attrs}>{}</{tag}>\n", text_markup(node, d, name)));
        return;
    }

    let children = node["children"].as_array().filter(|c| !c.is_empty());
    let note = not_loaded_comment(node, d);
    if children.is_some() || note.is_some() {
        out.push_str(&format!("{indent}<{tag}{attrs}>\n"));
        for child in children.into_iter().flatten() {
            render_markup(child, out, indent_level + 1, d, assets);
        }
        if let Some(note) = note { out.push_str(&format!("{indent}  {note}\n")); }
        out.push_str(&format!("{indent}</{tag}>\n"));
        return;
    }

    if d == Dialect::Jsx {
        out.push_str(&format!("{indent}<{tag}{attrs} />\n"));
    } else {
        out.push_str(&format!("{indent}<{tag}{attrs}></{tag}>\n"));
    }
}

/// The visible IMAGE paint that is drawn (the topmost one).
fn top_image(node: &Value) -> Option<&Value> {
    node["paintData"].as_array()?.iter().rfind(|p| p["type"] == "IMAGE" && p["visible"] != false)
}

/// Whether the original image file drawn as `cover`/`contain`/`repeat` reproduces the paint. A crop,
/// an image transform, a rotation, a paint opacity or a scaled tile cannot be done from the bytes alone.
fn image_exact(p: &Value) -> bool {
    let mode = p["scaleMode"].as_str().unwrap_or("FILL");
    matches!(mode, "FILL" | "FIT" | "TILE")
        && p["imageTransform"].is_null()
        && p["rotation"].as_f64().is_none_or(|r| r.abs() < 0.01)
        && p["opacity"].as_f64().is_none_or(|o| o > 0.999)
        && (mode != "TILE" || p["scalingFactor"].as_f64().is_none_or(|f| (f - 1.0).abs() < 0.001))
}

/// One CSS background layer for the original image under the paint's scale mode.
fn image_layer(paint: &Value, uri: &str) -> String {
    match paint["scaleMode"].as_str() {
        Some("FIT") => format!("url('{uri}') center/contain no-repeat"),
        Some("TILE") => format!("url('{uri}') 0 0/auto repeat"),
        _ => format!("url('{uri}') center/cover no-repeat"),
    }
}

/// The `background` value of a layer with an image: its paints in paint order (CSS lists the top
/// layer first), the image as `uri`, other image paints left out, unsupported paints dropped.
fn background_layers(node: &Value, uri: &str) -> String {
    let (width, height) = node_size(node);
    let top = top_image(node);
    let layers: Vec<String> = node["paintData"].as_array().into_iter().flatten().filter(|p| p["visible"] != false).rev().filter_map(|p| {
        if p["type"] == "IMAGE" { return top.filter(|t| std::ptr::eq(*t, p)).map(|t| image_layer(t, uri)); }
        let css = crate::mcp::tokens::paint_css(p, width, height).ok()?;
        Some(if p["type"] == "SOLID" { format!("linear-gradient({css}, {css})") } else { css })
    }).collect();
    if layers.is_empty() { image_layer(&Value::Null, uri) } else { layers.join(", ") }
}

// ── Plain HTML Generator ─────────────────────────────────────────────────────

/// What a layer is exported as: vector artwork (SVG), a childless image (PNG), or just the image
/// fill of a layer that has children drawn on top (the original image file).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AssetKind { Svg, Image, Fill }

/// Svg is inlined markup, SvgFile a path to the stored file; Image is a data URI or a path.
pub enum Asset { Svg(String), SvgFile(String), Image(String) }
pub type Assets = std::collections::HashMap<String, Asset>;

const VECTORS: [&str; 4] = ["VECTOR", "BOOLEAN_OPERATION", "STAR", "POLYGON"];
const SHAPES: [&str; 6] = ["VECTOR", "BOOLEAN_OPERATION", "STAR", "POLYGON", "LINE", "ELLIPSE"];

/// An auto-layout frame with padding is page structure (a header around a logo), not an icon:
/// its vector child is the asset, so the padding and alignment stay real CSS.
fn padded_layout(node: &Value) -> bool {
    node.pointer("/layout/padding").and_then(Value::as_str).and_then(|p| box4(&json!(p))).is_some_and(|b| b.iter().any(|v| *v > 0.0))
}

fn shape_only(node: &Value) -> bool {
    let kids = node["children"].as_array().map(Vec::as_slice).unwrap_or_default();
    !kids.is_empty() && kids.iter().all(|k| {
        let ty = k["type"].as_str().unwrap_or("");
        SHAPES.contains(&ty) || (ty != "TEXT" && shape_only(k))
    })
}

fn has_vector(node: &Value) -> bool {
    VECTORS.contains(&node["type"].as_str().unwrap_or("")) || node["children"].as_array().into_iter().flatten().any(has_vector)
}

/// Layers that must be exported instead of drawn from CSS: vector artwork (icons, logos) as SVG,
/// childless image fills as PNG, the image fill of a layer with children (the root included).
pub fn asset_targets(context: &Value) -> Vec<(String, AssetKind)> {
    fn walk(node: &Value, root: bool, out: &mut Vec<(String, AssetKind)>) {
        let (ty, id) = (node["type"].as_str().unwrap_or(""), node["id"].as_str());
        if let (false, Some(id)) = (node["isMask"] == true, id) {
            if !root && (VECTORS.contains(&ty) || (ty != "TEXT" && !padded_layout(node) && shape_only(node) && has_vector(node))) { out.push((id.to_string(), AssetKind::Svg)); return; }
            // Text with an image paint stays text.
            if ty != "TEXT" && top_image(node).is_some() {
                if node["children"].as_array().is_none_or(|c| c.is_empty()) { out.push((id.to_string(), AssetKind::Image)); return; }
                out.push((id.to_string(), AssetKind::Fill));
            }
        }
        for c in node["children"].as_array().into_iter().flatten() { walk(c, false, out); }
    }
    let mut out = Vec::new();
    walk(&normalize_html(context), true, &mut out);
    out
}

/// Head-comment notes for layers whose image (the original file, as a background) is drawn without
/// the crop, transform, rotation or opacity the design has.
pub fn fill_fidelity_notes(context: &Value) -> Vec<String> {
    let fills: Vec<String> = asset_targets(context).into_iter().filter(|(_, k)| *k == AssetKind::Fill).map(|(id, _)| id).collect();
    fn walk(node: &Value, fills: &[String], out: &mut Vec<String>) {
        if let (Some(id), Some(p)) = (node["id"].as_str().filter(|id| fills.iter().any(|f| f == id)), top_image(node)) {
            if !image_exact(p) { out.push(format!("{id}: image crop/transform/rotation/opacity ({}) was not reproduced; the original image is drawn instead", p["scaleMode"].as_str().unwrap_or("FILL"))); }
        }
        for c in node["children"].as_array().into_iter().flatten() { walk(c, fills, out); }
    }
    let mut out = Vec::new();
    walk(&normalize_html(context), &fills, &mut out);
    out
}

/// Colours as the node's own resolved value (its variable mode). A bound token becomes
/// `var(--token)` (or its mode variable) when a token table is active and the value matches one of
/// its modes; otherwise the literal stays, so a page never shows the wrong mode's value.
fn literal_colors(node: &Value) -> Value {
    let mut out = node.clone();
    if let Some(obj) = out.as_object_mut() {
        let literal = node["paintData"].as_array().into_iter().flatten()
            .rfind(|p| p["type"] == "SOLID" && p["visible"] != false).and_then(|p| p["color"].as_str().map(str::to_string));
        // `var(--x)/20` cannot carry an alpha in Tailwind 3, so a fill with its own opacity stays literal.
        let fill_var = || node["fillToken"].as_str().filter(|_| node["fillOpacity"].is_null()).zip(literal.as_deref()).and_then(|(t, l)| token_var(t, l));
        let resolved = || fill_var().or_else(|| literal.clone());
        if node["fill"].as_str().is_some_and(|f| f.contains("var(")) {
            match resolved() { Some(c) => { obj.insert("fill".into(), json!(c)); } None => { obj.remove("fill"); } }
        }
        if let Some(t) = obj.get_mut("text").and_then(Value::as_object_mut) {
            if t.get("color").and_then(Value::as_str).is_some_and(|c| c.contains("var(")) {
                match resolved() { Some(c) => { t.insert("color".into(), json!(c)); } None => { t.remove("color"); } }
            }
        }
        if let (Some(token), Some(stroke)) = (node["strokeToken"].as_str(), obj.get_mut("stroke").and_then(Value::as_object_mut)) {
            let var = stroke.get("color").and_then(Value::as_str).filter(|_| node["strokeOpacity"].is_null() && stroke.get("opacity").is_none_or(Value::is_null)).and_then(|c| token_var(token, c));
            if let Some(var) = var { stroke.insert("color".into(), json!(var)); }
        }
        if let Some(kids) = obj.get_mut("children").and_then(Value::as_array_mut) {
            for k in kids.iter_mut() { *k = literal_colors(k); }
        }
    }
    out
}

fn normalize_html(context: &Value) -> Value {
    literal_colors(&normalize(context.get("context").unwrap_or(context), None))
}

/// One exported page plus the shared CSS it needs: token variables and font-class rules.
pub struct Page {
    pub html: String,
    pub vars: std::collections::BTreeMap<String, String>,
    pub fonts: std::collections::BTreeMap<String, String>,
}

/// A complete page: Tailwind CDN, font stacks with fallbacks, the exported assets. With `links`
/// (hrefs of tokens.css and fonts.css) the CSS is shared and the page only links it; without,
/// the page is self-contained.
pub fn generate_html_page(context: &Value, assets: &Assets, tokens: Option<TokenTable>, links: Option<(&str, &str)>) -> Result<Page, String> {
    let ((name, body), vars, families) = with_tokens(tokens, || {
        let root = normalize_html(context);
        let mut body = String::new();
        render_markup(&root, &mut body, 1, Dialect::Html, assets);
        (root["name"].as_str().unwrap_or("Figma frame").to_string(), body)
    });
    let title = escape_text(&name, Dialect::Html);
    let fonts: std::collections::BTreeMap<String, String> = families.iter().map(|(class, family)| (class.clone(), font_rule(class, family))).collect();
    let css = match links {
        Some((tokens, fonts)) => format!("<link rel=\"stylesheet\" href=\"{tokens}\">\n<link rel=\"stylesheet\" href=\"{fonts}\">\n<style>body{{margin:0;-webkit-font-smoothing:antialiased}}</style>\n"),
        None => format!("<style>\nbody{{margin:0;-webkit-font-smoothing:antialiased}}\n{}{}</style>\n", crate::mcp::shared_css::merge_tokens("", &vars).0, fonts.values().map(|r| format!("{r}\n")).collect::<String>()),
    };
    let html = format!("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<title>{title}</title>\n<script src=\"https://cdn.tailwindcss.com\"></script>\n{css}</head>\n<body>\n{body}</body>\n</html>\n");
    Ok(Page { html, vars, fonts })
}

pub fn generate_html_document(context: &Value, assets: &Assets) -> Result<String, String> {
    generate_html_page(context, assets, None, None).map(|p| p.html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typography_keeps_exact_sizes_and_explicit_weights() {
        for (node, expected) in [
            (json!({"type":"TEXT", "fontSize":15.5, "fontWeight":"Semi Bold"}), vec!["text-[15.5px]", "font-semibold"]),
            (json!({"type":"TEXT", "text":{"fontSize":13, "fontWeight":"Regular"}}), vec!["text-[13px]", "font-normal"]),
            (json!({"typography":{"fontSize":"17.25px", "fontWeight":650}}), vec!["text-[17.25px]", "font-[650]"]),
            (json!({"typography":{"fontSize":22, "fontWeight":"Extra Bold Italic"}}), vec!["text-[22px]", "font-extrabold", "italic"]),
            (json!({"type":"TEXT", "text":{"fontSize":12, "lineHeight":"125%", "letterSpacing":"-0.24px", "align":"center", "textCase":"UPPER", "fontFamily":"Open Sans"}}),
                vec!["leading-[1.25]", "tracking-[-0.24px]", "text-center", "uppercase", "font-['Open_Sans']"]),
            (json!({"type":"TEXT", "size":{"height":18}, "text":{"fontSize":14, "lineHeight":"125%"}}), vec!["leading-[18px]"]),
            (json!({"type":"TEXT", "size":{"height":42}, "text":{"fontSize":14, "lineHeight":"125%"}}), vec!["leading-[1.25]"]),
        ] {
            let classes = node_to_tailwind_classes(&node);
            for class in expected { assert!(classes.iter().any(|c| c == class), "{classes:?}"); }
        }
    }

    #[test]
    fn exact_shadow_and_alpha_classes_are_preserved() {
        let node = json!({"type":"FRAME", "fill":"rgb(100% 0% 0% / 50%)", "fillOpacity":0.5,
            "effects":[{"type":"DROP_SHADOW", "color":"#00000020", "offset":{"x":1,"y":2}, "radius":7,"spread":-1},
                {"type":"INNER_SHADOW", "color":"rgba(255,0,0,0)", "offset":{"x":0,"y":0}, "radius":0,"spread":0},
                {"type":"DROP_SHADOW", "color":"#000", "offset":{"x":0,"y":0}, "radius":4, "blendMode":"MULTIPLY"},
                {"type":"BACKGROUND_BLUR", "radius":8}]});
        let classes = node_to_tailwind_classes(&node);
        assert!(classes.contains(&"bg-[rgba(255,0,0,0.5)]".into()));
        // The unsupported MULTIPLY shadow is skipped; the others survive.
        let shadow = classes.iter().find(|class| class.starts_with("shadow-[")).unwrap();
        assert!(shadow.contains("1px_2px_7px_-1px"));
        assert!(shadow.contains("inset_0px_0px_0px_0px_rgba(255,_0,_0,_0)"));
        assert!(classes.contains(&"[backdrop-filter:blur(4px)]".into()), "{classes:?}");
    }

    #[test]
    fn sizing_position_radius_and_strokes_follow_figma() {
        let tree = normalize(&json!({"type":"FRAME", "name":"Row", "layout":{"display":"flex","flexDirection":"row","gap":"12.5px","padding":"0px 0px 0px 0px","wrap":"wrap","rowGap":"8px","alignItems":"baseline"},
            "size":{"width":400,"height":300}, "borderRadius":"32px",
            "children":[
                {"type":"FRAME","name":"Fill","sizing":{"horizontal":"FILL","vertical":"FIXED"},"size":{"width":10,"height":44},
                    "stroke":{"color":"#ff0000","weight":{"top":0,"right":0,"bottom":2,"left":0}}, "borderRadius":"8px 8px 0px 0px"},
                {"type":"FRAME","name":"Badge","position":{"type":"absolute","x":380,"y":-4},"size":{"width":16,"height":16},"borderRadius":"100px",
                    "stroke":{"color":"#000","weight":2,"align":"OUTSIDE"}}
            ]}), None);
        let root = node_to_tailwind_classes(&tree);
        for c in ["flex-wrap", "gap-x-[12.5px]", "gap-y-2", "items-baseline", "rounded-[32px]", "relative"] {
            assert!(root.iter().any(|x| x == c), "{c} missing in {root:?}");
        }
        assert!(!root.iter().any(|x| x.contains("md:")));
        let fill = node_to_tailwind_classes(&tree["children"][0]);
        for c in ["flex-1", "h-[44px]", "shadow-[inset_0px_-2px_0_0_#ff0000]", "rounded-[8px_8px_0px_0px]"] {
            assert!(fill.iter().any(|x| x == c), "{c} missing in {fill:?}");
        }
        // Per-side strokes share one box-shadow with effect shadows; dashed ones stay borders.
        let merged = node_to_tailwind_classes(&json!({"type":"FRAME","stroke":{"color":"#b97862","weight":{"top":0,"right":0,"bottom":0,"left":3}},
            "effects":[{"type":"DROP_SHADOW","visible":true,"color":{"r":0,"g":0,"b":0,"a":0.25},"offset":{"x":0,"y":4},"radius":8,"spread":0,"blendMode":"NORMAL"}]}));
        let shadows: Vec<_> = merged.iter().filter(|c| c.starts_with("shadow-[")).collect();
        assert!(shadows.len() == 1 && shadows[0].starts_with("shadow-[inset_3px_0px_0_0_#b97862,_"), "{merged:?}");
        let dashed = node_to_tailwind_classes(&json!({"type":"FRAME","stroke":{"color":"#000000","dashed":true,"weight":{"top":0,"right":0,"bottom":1,"left":0}}}));
        assert!(dashed.contains(&"border-b".to_string()) && dashed.contains(&"border-dashed".to_string()), "{dashed:?}");
        let badge = node_to_tailwind_classes(&tree["children"][1]);
        for c in ["absolute", "left-[380px]", "top-[-4px]", "w-[16px]", "rounded-full", "outline outline-[2px]", "outline-black"] {
            assert!(badge.iter().any(|x| x == c), "{c} missing in {badge:?}");
        }
    }

    #[test]
    fn token_fills_and_layer_order_are_kept() {
        let node = json!({"type":"FRAME", "fill":"var(--surface-primary)", "paintData":[{"type":"SOLID","color":"#ffffff"}]});
        assert!(node_to_tailwind_classes(&node).contains(&"bg-[color:var(--surface-primary)]".into()));
        let text = json!({"type":"TEXT", "fill":"var(--text-neutral)", "characters":"Hi"});
        assert!(node_to_tailwind_classes(&text).contains(&"text-[color:var(--text-neutral)]".into()));
    }

    #[test]
    fn markup_escapes_text_and_html_closes_tags() {
        let ctx = json!({"name":"Box","type":"FRAME","layout":{"display":"flex","flexDirection":"column"},
            "children":[{"type":"TEXT","name":"Price","text":{"content":"Price {total} < 5"}},{"type":"RECTANGLE","name":"Line","size":{"width":10,"height":1}}]});
        let react = generate_code_from_context(&ctx, "react-tailwind", None).unwrap();
        assert!(react.contains(r#"{"Price {total} < 5"}"#), "{react}");
        let html = generate_code_from_context(&ctx, "html", None).unwrap();
        assert!(html.starts_with("<!doctype html>") && html.contains("cdn.tailwindcss.com"), "{html}");
        assert!(html.contains("Price &#123;total} &lt; 5"), "{html}");
        assert!(html.contains("class=\"") && !html.contains("className") && !html.contains("/>"), "{html}");
        for other in ["react-native", "vue-tailwind", "swiftui", "react-shadcn", "clean-spec"] {
            assert!(generate_code_from_context(&ctx, other, None).unwrap_err().contains("only 'html'"));
        }
    }

    #[test]
    fn html_uses_the_nodes_own_literal_colours_and_font_fallbacks() {
        let ctx = json!({"name":"Card","type":"FRAME","fill":"var(--bg)","paintData":[{"type":"SOLID","color":"#ff0000"}],
            "children":[{"type":"TEXT","name":"T","fill":"var(--t)","paintData":[{"type":"SOLID","color":"#00ff00"}],
                "text":{"content":"Hi","fontFamily":"Avenir Next LT Pro","fontSize":14,"color":"var(--t)"}}]});
        let html = generate_code_from_context(&ctx, "html", None).unwrap();
        assert!(!html.contains("var(--"), "{html}");
        assert!(html.contains("bg-[#ff0000]") && html.contains("text-[#00ff00]"), "{html}");
        assert!(html.contains("ff-avenir-next-lt-pro") && html.contains(".ff-avenir-next-lt-pro{font-family:'Avenir Next LT Pro',"), "{html}");
        assert!(!html.contains("font-['"), "{html}");
    }

    #[test]
    fn layout_quirks_match_figma_in_the_browser() {
        let ctx = json!({"id":"r","type":"FRAME","name":"R","layout":{"display":"flex","flexDirection":"column"},"children":[
            {"id":"a","type":"FRAME","name":"Wrap","maxWidth":1548,"sizing":{"horizontal":"FILL","vertical":"HUG"},"position":{"type":"absolute","x":10,"y":20},
                "layout":{"display":"flex","flexDirection":"row"},"children":[{"id":"b","type":"FRAME","name":"Abs","position":{"type":"absolute","x":1,"y":2}}]},
            {"id":"c","type":"FRAME","name":"Btn","stroke":{"color":"#a7a7a7","weight":1},"size":{"width":10,"height":10}},
            {"id":"t","type":"TEXT","name":"T","text":{"content":"Hours:\u{2028}Mon-Fri"}}]});
        let html = generate_code_from_context(&ctx, "html", None).unwrap();
        assert!(html.contains("Hours:<br>Mon-Fri"), "{html}");
        let wrap = html.lines().find(|l| l.contains("data-node-id=\"a\"")).unwrap();
        assert!(wrap.contains("absolute") && !wrap.split('"').nth(1).unwrap().split(' ').any(|c| c == "relative"), "{wrap}");
        assert!(wrap.contains("mx-auto"), "{wrap}");
        let btn = html.lines().find(|l| l.contains("data-node-id=\"c\"")).unwrap();
        assert!(!btn.contains("outline ") || btn.contains("outline-1"), "{btn}");
    }

    #[test]
    fn tokens_become_variables_per_mode_and_pages_share_the_css() {
        let table = TokenTable::from_variables(&json!({
            "resolvedTokens": {"radius-8": 8, "space-16": 16, "Text/Brand/Primary": "#000000"},
            "resolvedTokensByMode": {"Mobile": {"radius-8": 6}}
        }));
        let card = |radius: f64| json!({"type":"FRAME","name":"Card","id":"1:1","borderRadius":format!("{radius}px"),"radiusToken":"radius-8",
            "layout":{"display":"flex","flexDirection":"row","gap":"16px","padding":"16px 16px 16px 16px"},"gapToken":"space-16","paddingToken":"space-16",
            "children":[{"type":"TEXT","id":"1:2","name":"T","fill":"var(--text-brand-primary)","fillToken":"Text/Brand/Primary",
                "paintData":[{"type":"SOLID","color":"#000000"}],"text":{"content":"Hi","fontFamily":"Inter","fontSize":14,"color":"var(--text-brand-primary)"}}]});
        let web = generate_html_page(&card(8.0), &Assets::new(), Some(table.clone()), Some(("../tokens.css", "../fonts.css"))).unwrap();
        let mobile = generate_html_page(&card(6.0), &Assets::new(), Some(table), None).unwrap();
        assert!(web.html.contains("rounded-[var(--radius-8)]") && web.html.contains("gap-[var(--space-16)]") && web.html.contains("p-[var(--space-16)]"), "{}", web.html);
        assert!(web.html.contains("text-[color:var(--text-brand-primary)]") && web.html.contains("href=\"../tokens.css\"") && !web.html.contains("<style>\nbody"), "{}", web.html);
        assert!(mobile.html.contains("rounded-[var(--radius-8--mobile)]") && mobile.html.contains("--radius-8--mobile:6px;") && mobile.html.contains("--radius-8:8px;"), "{}", mobile.html);
        assert!(web.fonts.contains_key("ff-inter") && !web.vars.contains_key("--radius-8--mobile"));
        // No table (variables unreadable): the literal values stay.
        assert!(generate_html_document(&card(6.0), &Assets::new()).unwrap().contains("rounded-md"));
    }

    #[test]
    fn image_under_children_is_a_background_and_assets_carry_node_ids() {
        let ctx = json!({"type":"FRAME","name":"Page","id":"0:1","children":[{"type":"FRAME","name":"Hero","id":"1:1","size":{"width":100,"height":50},
            "paintData":[{"type":"IMAGE","imageHash":"h","visible":true}],
            "children":[{"type":"TEXT","id":"1:2","name":"T","characters":"Hi","text":{"content":"Hi"}},
                        {"type":"VECTOR","id":"1:3","name":"icon","size":{"width":16,"height":16}}]}]});
        assert_eq!(asset_targets(&ctx), vec![("1:1".to_string(), AssetKind::Fill), ("1:3".to_string(), AssetKind::Svg)]);
        let mut assets = Assets::new();
        assets.insert("1:1".into(), Asset::Image("assets/a%20b.jpg".into()));
        assets.insert("1:3".into(), Asset::SvgFile("assets/i.svg".into()));
        let html = generate_html_document(&ctx, &assets).unwrap();
        assert!(html.contains("style=\"background:url('assets/a%20b.jpg') center/cover no-repeat\"") && html.contains(">Hi<"), "{html}");
        assert!(html.contains("data-node-id=\"1:2\""), "{html}");
        assert_eq!(html.matches("bg-cover").count(), 0, "{html}");
        assert!(html.contains("<img src=\"assets/i.svg\"") && html.contains("data-node-id=\"1:3\"") && html.contains("data-node-id=\"1:1\""), "{html}");
    }

    fn hero(paints: Value, id: &str) -> Value {
        json!({"type":"FRAME","name":"Hero","id":id,"size":{"width":100,"height":50},"paintData":paints,
            "children":[{"type":"TEXT","id":"9:2","name":"T","characters":"Hi","text":{"content":"Hi"}}]})
    }

    #[test]
    fn root_frame_image_fill_is_exported_and_keeps_children() {
        let ctx = hero(json!([{"type":"IMAGE","imageHash":"h","visible":true}]), "0:1");
        assert_eq!(asset_targets(&ctx), vec![("0:1".to_string(), AssetKind::Fill)]);
        let mut assets = Assets::new();
        assets.insert("0:1".into(), Asset::Image("assets/p.jpg".into()));
        let html = generate_html_document(&ctx, &assets).unwrap();
        assert!(html.contains("background:url('assets/p.jpg') center/cover no-repeat") && html.contains(">Hi<") && html.contains("data-node-id=\"0:1\""), "{html}");
    }

    #[test]
    fn gradient_over_an_image_fill_is_layered_in_one_background() {
        let grad = json!({"type":"GRADIENT_LINEAR","visible":true,"gradientTransform":[[0.0,1.0,0.0],[-1.0,0.0,1.0]],
            "gradientStops":[{"position":0.0,"color":"rgba(0,0,0,0)","rgba":{"r":0,"g":0,"b":0,"a":0}},{"position":1.0,"color":"#000000","rgba":{"r":0,"g":0,"b":0,"a":1}}]});
        let ctx = json!({"type":"FRAME","name":"P","id":"0:1","children":[hero(json!([{"type":"IMAGE","imageHash":"h","visible":true}, grad]), "1:1")]});
        let mut assets = Assets::new();
        assets.insert("1:1".into(), Asset::Image("assets/p.jpg".into()));
        let html = generate_html_document(&ctx, &assets).unwrap();
        let style = html.split("style=\"background:").nth(1).and_then(|s| s.split('"').next()).unwrap_or_default().to_string();
        assert!(style.starts_with("linear-gradient(") && style.contains("url('assets/p.jpg')") && style.find("linear-gradient") < style.find("url("), "{style}");
        assert!(!html.contains("[background:"), "{html}");
    }

    #[test]
    fn text_with_an_image_paint_stays_text() {
        let ctx = json!({"type":"FRAME","name":"P","id":"0:1","children":[
            {"type":"TEXT","id":"1:1","name":"T","characters":"Sale","text":{"content":"Sale"},"paintData":[{"type":"IMAGE","imageHash":"h","visible":true}]}]});
        assert!(asset_targets(&ctx).is_empty());
        assert!(generate_html_document(&ctx, &Assets::new()).unwrap().contains(">Sale<"));
    }

    #[test]
    fn childless_tile_image_has_no_conflicting_background_classes() {
        let ctx = json!({"type":"FRAME","name":"P","id":"0:1","children":[
            {"type":"RECTANGLE","id":"1:1","name":"Tile","size":{"width":50,"height":50},"paintData":[{"type":"IMAGE","imageHash":"h","scaleMode":"TILE"}]}]});
        let mut assets = Assets::new();
        assets.insert("1:1".into(), Asset::Image("assets/t.png".into()));
        let html = generate_html_document(&ctx, &assets).unwrap();
        assert!(!html.contains("bg-repeat") && !html.contains("bg-contain") && html.contains("url('assets/t.png') center/cover no-repeat"), "{html}");
    }

    #[test]
    fn scale_modes_and_unreproducible_crops() {
        let fit = hero(json!([{"type":"IMAGE","imageHash":"h","scaleMode":"FIT"}]), "1:1");
        let tile = hero(json!([{"type":"IMAGE","imageHash":"h","scaleMode":"TILE"}]), "1:2");
        let crop = hero(json!([{"type":"IMAGE","imageHash":"h","scaleMode":"CROP","imageTransform":[[1,0,0],[0,1,0]]}]), "1:3");
        let ctx = json!({"type":"FRAME","name":"P","id":"0:1","children":[fit, tile, crop]});
        let mut assets = Assets::new();
        for (id, f) in [("1:1", "f"), ("1:2", "t"), ("1:3", "c")] { assets.insert(id.into(), Asset::Image(format!("assets/{f}.png"))); }
        let html = generate_html_document(&ctx, &assets).unwrap();
        assert!(html.contains("url('assets/f.png') center/contain no-repeat") && html.contains("url('assets/t.png') 0 0/auto repeat"), "{html}");
        let notes = fill_fidelity_notes(&ctx);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("1:3:") && notes[0].contains("not reproduced"), "{notes:?}");
        // A childless crop is its rendered PNG: no note needed, no transform lost.
        let lone = json!({"type":"FRAME","id":"0:1","name":"P","children":[{"type":"RECTANGLE","id":"2:1","name":"R","paintData":[{"type":"IMAGE","imageHash":"h","scaleMode":"CROP"}]}]});
        assert_eq!(asset_targets(&lone), vec![("2:1".to_string(), AssetKind::Image)]);
        assert!(fill_fidelity_notes(&lone).is_empty());
    }

    #[test]
    fn gap_token_never_binds_the_wrap_row_gap_and_unsafe_fonts_are_neutralised() {
        let table = TokenTable::from_variables(&json!({"resolvedTokens": {"space-8": 8}, "resolvedTokensByMode": {}}));
        let node = json!({"type":"FRAME","name":"W","id":"1:1","gapToken":"space-8",
            "layout":{"display":"flex","flexDirection":"row","wrap":"wrap","gap":"8px","rowGap":"8px"},
            "children":[{"type":"TEXT","id":"1:2","characters":"x","text":{"content":"x","fontFamily":"Bad</style><script>1</script>","fontSize":12}}]});
        let page = generate_html_page(&node, &Assets::new(), Some(table), None).unwrap();
        assert!(page.html.contains("gap-x-[var(--space-8)]") && page.html.contains("gap-y-2"), "{}", page.html);
        assert!(!page.html.contains("<script>1") && !page.fonts.values().any(|r| r.contains('<')), "{}", page.html);
    }

    #[test]
    fn vectors_and_image_fills_become_assets_and_are_inlined() {
        let ctx = json!({"id":"root","type":"FRAME","name":"R","layout":{"display":"flex","flexDirection":"row"},"children":[
            {"id":"icon","type":"INSTANCE","name":"Search","size":{"width":20,"height":20},"children":[{"id":"v","type":"VECTOR"}]},
            {"id":"dot","type":"FRAME","name":"Dot","children":[{"id":"e","type":"ELLIPSE"}]},
            {"id":"qr","type":"RECTANGLE","name":"QR","size":{"width":56,"height":56},"paintData":[{"type":"IMAGE","imageHash":"h"}]},
            {"id":"t","type":"TEXT","name":"T","text":{"content":"x"}}]});
        assert_eq!(asset_targets(&ctx), vec![("icon".to_string(), AssetKind::Svg), ("qr".to_string(), AssetKind::Image)]);
        let mut assets = Assets::new();
        assets.insert("icon".into(), Asset::Svg("<svg id=\"s\"></svg>".into()));
        assets.insert("qr".into(), Asset::Image("data:image/png;base64,AAAA".into()));
        let html = generate_html_document(&ctx, &assets).unwrap();
        assert!(html.contains("<svg id=\"s\"></svg></div>") && html.contains("background:url('data:image/png;base64,AAAA') center/cover no-repeat"), "{html}");
    }

    /// Real `get_design_context` output captured from the plugin.
    #[test]
    fn real_plugin_context_renders_tree_text_and_layout() {
        let raw: Value = serde_json::from_str(include_str!("../../tests/fixtures/design-context-checkout.json")).unwrap();
        let code = generate_code_from_context(&raw, "react-tailwind", None).unwrap();
        assert!(code.contains("export const OptionContainer"));
        assert!(code.matches("<div").count() > 5, "{code}");
        assert!(code.contains(">Home<") && code.contains(">Checkout<"), "{code}");
        assert!(code.contains("flex flex-col") && code.contains("pt-10") && code.contains("pb-20"), "{code}");
        assert!(code.contains("text-[color:var(--text-neutral-secondary)]"), "{code}");
        let html = generate_code_from_context(&raw, "html", None).unwrap();
        assert!(html.contains(">Home<") && !html.contains("var(--"), "{html}");
    }

    #[test]
    fn unordered_list_text_gets_a_hanging_bullet() {
        let node = json!({"type":"TEXT","name":"Item","text":{"content":"Account","fontSize":16,"listType":"UNORDERED"}});
        let classes = node_to_tailwind_classes(&node);
        for c in ["pl-[1.5em]", "-indent-[1.5em]", "before:content-['•']", "before:w-[1.5em]"] {
            assert!(classes.contains(&c.to_string()), "{c} missing in {classes:?}");
        }
        let plain = node_to_tailwind_classes(&json!({"type":"TEXT","name":"Item","text":{"content":"Account","fontSize":16}}));
        assert!(!plain.iter().any(|c| c.starts_with("before:")));
    }

    #[test]
    fn test_color_opacity_tailwind_generation() {
        let node_rgba = json!({"name": "Overlay", "type": "FRAME", "fill": "rgba(0, 0, 0, 0.3)"});
        assert!(node_to_tailwind_classes(&node_rgba).contains(&"bg-black/30".to_string()));
        let node_hex_with_opacity = json!({"name": "Backdrop", "type": "FRAME", "fill": "#000000", "fillOpacity": 0.3,
            "stroke": { "color": "#ffffff", "opacity": 0.5 }});
        let classes_hex = node_to_tailwind_classes(&node_hex_with_opacity);
        assert!(classes_hex.contains(&"bg-black/30".to_string()));
        assert!(classes_hex.contains(&"outline-white/50".to_string()) && classes_hex.contains(&"outline-offset-[-1px]".to_string()), "{classes_hex:?}");
    }
}
