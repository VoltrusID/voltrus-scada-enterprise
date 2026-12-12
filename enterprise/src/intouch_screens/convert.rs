//! One InTouch window → one Voltrus screen (docs/screen-format.md in core).
//!
//! Shapes, text, buttons and bitmaps become `shape`, `text` and `image`
//! parts in file order (file order is z-order). Cells, symbols and wizards
//! that store their drawing expanded become flat groups; their links reach
//! their members. Animation links become bindings, touch links click actions.
//! What has no Voltrus twin becomes a labelled placeholder or a marker, and
//! every loss is written to the report.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::dib;
use super::expr::{self, NameMap, Simple, Unmapped};
use super::report::{Loss, WindowReport};
use super::win::{Object, Window, WindowKind, color, cstr};

/// Button face colour (Windows 3D face): `.win` files do not store one.
const BUTTON_FACE: &str = "#d4d0c8";
const PLACEHOLDER_STROKE: &str = "#c026d3";
const PLACEHOLDER_FILL: &str = "rgba(192, 38, 211, 0.08)";
const MARKER_STROKE: &str = "#e8590c";
/// A rectangle that only takes clicks (a group's touch links).
const HIT_FILL: &str = "rgba(0, 0, 0, 0)";

/// What all windows share while converting.
pub struct Ctx<'a> {
    pub names: &'a NameMap,
    /// Window number → screen id, for every window converted.
    pub screens: &'a BTreeMap<u32, String>,
    /// Lower-case window name → number (for `Show "Name"` in scripts).
    pub by_name: &'a HashMap<String, u32>,
    /// Screen origin of the main (replace) windows: overlays and popups open
    /// at their own position minus this.
    pub origin: (i32, i32),
    /// Draw markers over parts that lost a link.
    pub markers: bool,
}

/// What windows add to the project besides their screen.
#[derive(Default)]
pub struct Shared {
    /// Image id (SHA-256) → PNG bytes.
    pub images: BTreeMap<String, Vec<u8>>,
    pub image_uses: usize,
    /// Script entries (`scripts` section).
    pub scripts: Vec<Value>,
    pub actions_from_scripts: usize,
}

#[derive(Clone, Default)]
struct Inherit {
    group: Option<String>,
    visible: Vec<String>,
    fill: Option<Value>,
    stroke: Option<Value>,
    color: Option<Value>,
    blink: Option<Value>,
    offset_x: Option<Value>,
    offset_y: Option<Value>,
    /// A group's rotation: binding and centre (stage px).
    rotate: Option<(Value, f64, f64)>,
}

/// The effect of one object's links.
#[derive(Default)]
struct Effects {
    bindings: Map<String, Value>,
    config: Map<String, Value>,
    actions: Vec<Value>,
    losses: Vec<(String, &'static str, String, bool)>,
}

impl Effects {
    fn lose(&mut self, what: &str, u: &Unmapped) {
        self.losses
            .push((what.into(), u.reason(), u.item().to_string(), true));
    }
    fn lose_reason(
        &mut self,
        what: &str,
        reason: &'static str,
        detail: impl Into<String>,
        visible: bool,
    ) {
        self.losses
            .push((what.into(), reason, detail.into(), visible));
    }
}

struct Builder<'a, 'b> {
    ctx: &'a Ctx<'a>,
    shared: &'b mut Shared,
    number: u32,
    rows: Vec<Value>,
    seq: usize,
    groups: usize,
    report: WindowReport,
    bounds: (i32, i32),
}

fn link_name(code: i32) -> &'static str {
    match code {
        201 => "line colour",
        202 => "line colour (analog)",
        301 => "fill colour",
        302 => "fill colour (analog)",
        801 => "text colour",
        401 => "push button",
        402 => "action script",
        403 => "show window",
        404 => "hide window",
        501 | 511 => "slider",
        521 | 531 => "location",
        541 | 551 => "size",
        561 | 571 => "percent fill",
        581 => "visibility",
        583 => "blink",
        585 => "disable",
        608 => "analog input",
        609 => "string input",
        610 => "discrete input",
        611 => "analog display",
        612 => "string display",
        613 => "discrete display",
        720 => "orientation",
        _ => "link",
    }
}

fn object_name(code: i32) -> &'static str {
    match code {
        2 => "bitmap",
        3 => "ellipse",
        4 => "symbol",
        5 | 6 => "line",
        7 => "polygon",
        8 => "polyline",
        9 => "rectangle",
        10 => "rounded rectangle",
        12 => "cell",
        13 => "text",
        14 => "real-time trend",
        16 => "historical trend",
        17 => "button",
        18 | 21 => "ActiveX / legacy wizard",
        19 => "wizard",
        20 => "ActiveX",
        24 => "ArchestrA symbol",
        _ => "object",
    }
}

fn num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn expr_binding(e: String) -> Value {
    json!({"kind": "expr", "expr": e})
}

/// `!(e)` with the parentheses only when needed.
fn negate(e: &str) -> String {
    format!("!({e})")
}

/// Discrete colour: `(e) ? true_colour : false_colour`.
fn discrete_color(e: &str, t: &str, f: &str) -> Value {
    expr_binding(format!("({e}) ? \"{t}\" : \"{f}\""))
}

/// How a wizard or other container object is treated.
enum Kind {
    Container,
    Placeholder(&'static str, String),
    Leaf,
}

fn classify(o: &Object) -> Kind {
    let class = o.class.clone().unwrap_or_default();
    let lower = class.to_ascii_lowercase();
    match o.code {
        12 | 4 => Kind::Container,
        19 => {
            if lower.starts_with("wzalm") || lower.contains("alarm") {
                Kind::Placeholder("alarm_wizard", class)
            } else if lower.contains("trend") {
                Kind::Placeholder("trend", class)
            } else if lower.starts_with("wc") {
                Kind::Placeholder("windows_control", class)
            } else if lower.starts_with("ocx") {
                Kind::Placeholder("activex", class)
            } else {
                Kind::Container
            }
        }
        14 | 16 => Kind::Placeholder("trend", object_name(o.code).to_string()),
        18 | 20 | 21 => {
            let name = o
                .props
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("wcName"))
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
                .unwrap_or(class);
            if lower.contains("alm") || lower.contains("alarm") {
                Kind::Placeholder("alarm_wizard", name)
            } else {
                Kind::Placeholder("activex", name)
            }
        }
        24 => Kind::Placeholder(
            "archestra_symbol",
            o.symbol_ref
                .clone()
                .unwrap_or_else(|| "ArchestrA symbol".into()),
        ),
        2 | 3 | 5..=10 | 13 | 17 => Kind::Leaf,
        _ => Kind::Placeholder("unknown_object", format!("type {}", o.code)),
    }
}

fn bbox_of(o: &Object) -> Option<[i32; 4]> {
    if let Some(b) = o.bbox {
        return Some([
            b[0].min(b[2]),
            b[1].min(b[3]),
            b[0].max(b[2]),
            b[1].max(b[3]),
        ]);
    }
    let mut pts: Vec<[i32; 2]> = o.points.clone();
    pts.extend(o.p1);
    pts.extend(o.p2);
    if pts.is_empty() {
        let mut all = Vec::new();
        o.walk(&mut all);
        let boxes: Vec<[i32; 4]> = all.iter().filter_map(|c| c.bbox).collect();
        if boxes.is_empty() {
            return None;
        }
        return Some([
            boxes.iter().map(|b| b[0].min(b[2])).min()?,
            boxes.iter().map(|b| b[1].min(b[3])).min()?,
            boxes.iter().map(|b| b[0].max(b[2])).max()?,
            boxes.iter().map(|b| b[1].max(b[3])).max()?,
        ]);
    }
    Some([
        pts.iter().map(|p| p[0]).min()?,
        pts.iter().map(|p| p[1]).min()?,
        pts.iter().map(|p| p[0]).max()?,
        pts.iter().map(|p| p[1]).max()?,
    ])
}

fn font_size(h: i32) -> i64 {
    if h < 0 {
        (-h) as i64
    } else if h > 0 {
        ((h as f64) * 0.85).round().max(1.0) as i64
    } else {
        13
    }
}

fn font_weight(w: i32) -> &'static str {
    match (w + 50) / 100 * 100 {
        ..=100 if w > 0 => "100",
        200 => "200",
        300 => "300",
        500 => "500",
        600 => "600",
        700 => "bold",
        800 => "800",
        900.. => "900",
        _ => "normal",
    }
}

/// The text of a value display is its format: a run of `#` (digits, `.` for
/// the decimals) and the literal text around it, e.g. `####.# kg/h` →
/// `%.1f kg/h`. Text without a `#` run → `%g`.
fn value_format(text: &str) -> String {
    let t = text.trim();
    let chars: Vec<char> = t.chars().collect();
    let Some(start) = chars.iter().position(|c| *c == '#') else {
        return "%g".into();
    };
    let mut end = start;
    while end < chars.len() && matches!(chars[end], '#' | '.' | '0' | ',') {
        end += 1;
    }
    let run: String = chars[start..end].iter().collect();
    let decimals = run
        .rfind('.')
        .map(|d| {
            run[d + 1..]
                .chars()
                .filter(|c| *c == '#' || *c == '0')
                .count()
        })
        .unwrap_or(0);
    let esc = |s: &[char]| s.iter().collect::<String>().replace('%', "%%");
    format!(
        "{}%.{decimals}f{}",
        esc(&chars[..start]),
        esc(&chars[end..])
    )
}

impl<'a, 'b> Builder<'a, 'b> {
    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("o{}", self.seq)
    }

    fn push(&mut self, id: &str, ty: &str, b: [i32; 4], mut config: Map<String, Value>) {
        let z = self.rows.len();
        config.insert("z".into(), json!(z));
        self.rows.push(json!({
            "equipment_id": id,
            "equipment_type": ty,
            "x": b[0],
            "y": b[1],
            "width": (b[2] - b[0]).max(1),
            "height": (b[3] - b[1]).max(1),
            "config": Value::Object(config),
        }));
    }

    fn resolve(&self, e: &str) -> Result<String, Unmapped> {
        expr::translate(e, self.ctx.names)
    }

    fn tag_ref(&self, name: &str) -> Result<String, Unmapped> {
        self.ctx.names.resolve(name)
    }

    fn open_action(&self, number: i32, fx: &mut Effects, what: &str, close: bool) {
        match self.ctx.screens.get(&(number as u32)) {
            Some(id) => fx.actions.push(if close {
                json!({"do": "close", "screen": id})
            } else {
                json!({"do": "open", "screen": id})
            }),
            None => fx.lose_reason(what, "missing_window", format!("window {number}"), true),
        }
    }

    fn script_stub(&mut self, name: String, origin: &str, source: &str) {
        let mut text = format!(
            "// Converted from InTouch ({origin}). Not translated: the original\n// QuickScript follows; rewrite it, then enable this script.\n//\n"
        );
        for line in source.lines() {
            text.push_str("// ");
            text.push_str(line.trim_end());
            text.push('\n');
        }
        self.shared.scripts.push(json!({
            "name": name,
            "enabled": false,
            "source": text,
        }));
        self.report.scripts += 1;
    }

    /// The links of `o` as bindings, actions and config, for a part of kind
    /// `part` (`shape`, `text`, `image`, `group`).
    fn links(&mut self, o: &Object, part: &str, id: &str, b: [i32; 4]) -> Effects {
        let mut fx = Effects::default();
        let w = (b[2] - b[0]).max(1) as f64;
        let h = (b[3] - b[1]).max(1) as f64;
        for (li, l) in o.links.iter().enumerate() {
            let what = link_name(l.code);
            let src = l.expr().unwrap_or_default();
            let tr = || expr::translate(&src, self.ctx.names);
            match l.code {
                201 | 301 | 801 => {
                    let (key, ok) = match (l.code, part) {
                        (201, "shape") => ("stroke", true),
                        (301, "shape") => ("fill", true),
                        (801 | 201, "text") => ("color", true),
                        (_, "group") => (
                            ["stroke", "fill", "color"][[201, 301, 801]
                                .iter()
                                .position(|c| *c == l.code)
                                .unwrap_or(0)],
                            true,
                        ),
                        _ => ("", false),
                    };
                    if !ok {
                        continue;
                    }
                    let (Some(f), Some(t)) = (l.int(0x8005), l.int(0x8006)) else {
                        continue;
                    };
                    match tr() {
                        Ok(e) => {
                            fx.bindings
                                .insert(key.into(), discrete_color(&e, &color(t), &color(f)));
                        }
                        Err(u) => fx.lose(what, &u),
                    }
                }
                202 | 302 => {
                    let key = match (l.code, part) {
                        (202, "shape") => "stroke",
                        (302, "shape") => "fill",
                        (202, "text") => "color",
                        (202, "group") => "stroke",
                        (302, "group") => "fill",
                        _ => continue,
                    };
                    let colours = l.ints(0x8008);
                    let bps = l.numbers(0x8022);
                    if colours.len() < 5 || bps.len() < 4 {
                        fx.lose_reason(what, "unsupported_link", "colour table not found", false);
                        continue;
                    }
                    match tr() {
                        Ok(e) => {
                            let cases: Vec<Value> = (0..4)
                                .rev()
                                .map(|i| json!({"op": ">=", "v": num(bps[i]), "out": color(colours[i + 1])}))
                                .collect();
                            fx.bindings.insert(
                                key.into(),
                                json!({"kind": "map", "expr": e, "cases": cases, "else": color(colours[0])}),
                            );
                        }
                        Err(u) => fx.lose(what, &u),
                    }
                }
                581 => match tr() {
                    Ok(e) => {
                        let e = if l.int(0x8007) == Some(1871) {
                            negate(&e)
                        } else {
                            e
                        };
                        fx.bindings.insert("visible".into(), expr_binding(e));
                    }
                    Err(u) => fx.lose(what, &u),
                },
                583 => match tr() {
                    Ok(e) => {
                        fx.bindings.insert("blink".into(), expr_binding(e));
                        let speed = match l.int(0x8032) {
                            Some(2091) => "slow",
                            Some(2093) => "fast",
                            _ => "medium",
                        };
                        fx.config.insert("blinkSpeed".into(), json!(speed));
                        // 0: blink with these colours; 1: blink invisible.
                        if l.int(0x802E) == Some(0) {
                            match part {
                                "text" => {
                                    if let Some(c) = l.int(0x802F) {
                                        fx.config.insert("blinkColor".into(), json!(color(c)));
                                    }
                                }
                                "shape" | "group" => {
                                    if let Some(c) = l.int(0x8031) {
                                        fx.config.insert("blinkFill".into(), json!(color(c)));
                                    }
                                    if let Some(c) = l.int(0x8030) {
                                        fx.config.insert("blinkStroke".into(), json!(color(c)));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(u) => fx.lose(what, &u),
                },
                585 => match tr() {
                    Ok(e) => {
                        let e = if l.int(0x8039) == Some(1) {
                            negate(&e)
                        } else {
                            e
                        };
                        fx.bindings.insert("disabled".into(), expr_binding(e));
                    }
                    // Mostly $AccessLevel tests: Voltrus roles decide who may operate.
                    Err(u) => {
                        let visible = u.reason() != "system_tag";
                        fx.lose_reason(what, u.reason(), u.item().to_string(), visible);
                    }
                },
                561 | 571 if part == "shape" => match tr() {
                    Ok(e) => {
                        let (v0, v1) = (
                            l.number(0x8017).unwrap_or(0.0),
                            l.number(0x8018).unwrap_or(100.0),
                        );
                        let (p0, p1) = (
                            l.number(0x801E).unwrap_or(0.0),
                            l.number(0x801F).unwrap_or(100.0),
                        );
                        fx.bindings.insert(
                            "fillPercent".into(),
                            expr_binding(format!(
                                "scale({e}, {}, {}, {}, {})",
                                num(v0),
                                num(v1),
                                num(p0),
                                num(p1)
                            )),
                        );
                        let dir = if l.code == 561 {
                            if l.int(0x8020) == Some(1806) {
                                "down"
                            } else {
                                "up"
                            }
                        } else if l.int(0x8021) == Some(1808) {
                            "left"
                        } else {
                            "right"
                        };
                        fx.config.insert("fillDirection".into(), json!(dir));
                        if let Some(c) = l.int(0x8023) {
                            fx.config.insert("fillBackground".into(), json!(color(c)));
                        }
                    }
                    Err(u) => fx.lose(what, &u),
                },
                521 | 531 => match tr() {
                    Ok(e) => {
                        let (v0, v1) = (
                            l.number(0x8017).unwrap_or(0.0),
                            l.number(0x8018).unwrap_or(100.0),
                        );
                        let (a, z) = (l.int(0x801B).unwrap_or(0), l.int(0x801C).unwrap_or(0));
                        let key = if l.code == 521 { "offsetY" } else { "offsetX" };
                        fx.bindings.insert(
                            key.into(),
                            expr_binding(format!(
                                "scale({e}, {}, {}, {}, {})",
                                num(v0),
                                num(v1),
                                -a,
                                z
                            )),
                        );
                    }
                    Err(u) => fx.lose(what, &u),
                },
                541 | 551 if part != "group" => match tr() {
                    Ok(e) => {
                        let (v0, v1) = (
                            l.number(0x8017).unwrap_or(0.0),
                            l.number(0x8018).unwrap_or(100.0),
                        );
                        let (p0, p1) = (l.int(0x801B).unwrap_or(0), l.int(0x801C).unwrap_or(100));
                        let (key, origin_key, origin) = if l.code == 541 {
                            (
                                "scaleY",
                                "originY",
                                match l.int(0x8010) {
                                    Some(1811) => 0.0,
                                    Some(1812) => 0.5,
                                    _ => 1.0,
                                },
                            )
                        } else {
                            (
                                "scaleX",
                                "originX",
                                match l.int(0x801D) {
                                    Some(1814) => 0.0,
                                    Some(1815) => 0.5,
                                    _ => 1.0,
                                },
                            )
                        };
                        fx.bindings.insert(
                            key.into(),
                            expr_binding(format!(
                                "scale({e}, {}, {}, {p0}, {p1}) / 100",
                                num(v0),
                                num(v1)
                            )),
                        );
                        fx.config.insert(origin_key.into(), json!(origin));
                    }
                    Err(u) => fx.lose(what, &u),
                },
                720 => match tr() {
                    Ok(e) => {
                        let v0 = l.number(0x8033).unwrap_or(0.0);
                        let v1 = l.number(0x8034).unwrap_or(360.0);
                        let a0 = l.number(0x8035).unwrap_or(0.0);
                        let a1 = l.number(0x8036).unwrap_or(360.0);
                        fx.bindings.insert(
                            "rotateBy".into(),
                            expr_binding(format!(
                                "scale({e}, {}, {}, {}, {})",
                                num(v0),
                                num(v1),
                                num(a0),
                                num(a1)
                            )),
                        );
                        let dx = l.number(0x8037).unwrap_or(0.0);
                        let dy = l.number(0x8038).unwrap_or(0.0);
                        if dx != 0.0 || dy != 0.0 {
                            fx.config.insert(
                                "originX".into(),
                                json!(((0.5 + dx / w) * 1000.0).round() / 1000.0),
                            );
                            fx.config.insert(
                                "originY".into(),
                                json!(((0.5 + dy / h) * 1000.0).round() / 1000.0),
                            );
                        }
                    }
                    Err(u) => fx.lose(what, &u),
                },
                501 | 511 => {
                    let tag = l.text(0x8009).unwrap_or_default();
                    match self.tag_ref(&tag) {
                        Ok(r) => {
                            let (v0, v1) = (
                                l.number(0x8017).unwrap_or(0.0),
                                l.number(0x8018).unwrap_or(100.0),
                            );
                            let (back, fwd) =
                                (l.int(0x801B).unwrap_or(0), l.int(0x801C).unwrap_or(0));
                            let axis = if l.code == 501 { "y" } else { "x" };
                            // Voltrus slides from the designed position; InTouch
                            // may also slide back from it (kept: the forward part).
                            let slider = if back == 0 || fwd > 0 {
                                let start = if back > 0 && back + fwd > 0 {
                                    v0 + (v1 - v0) * back as f64 / (back + fwd) as f64
                                } else {
                                    v0
                                };
                                json!({"tag": r, "axis": axis, "min": num(start), "max": num(v1), "travel": fwd})
                            } else {
                                json!({"tag": r, "axis": axis, "min": num(v1), "max": num(v0), "travel": -back})
                            };
                            fx.config.insert("slider".into(), slider);
                        }
                        Err(u) => fx.lose(what, &u),
                    }
                }
                401 => {
                    let tag = l.text(0x8009).unwrap_or_default();
                    match self.tag_ref(&tag) {
                        Ok(r) => {
                            let mode = match l.int(0x800C) {
                                Some(1850) => "momentary",
                                Some(1851) => {
                                    fx.lose_reason(what, "reverse_button", tag.clone(), false);
                                    "reset"
                                }
                                Some(1852) => "toggle",
                                Some(1853) => "reset",
                                _ => "set",
                            };
                            fx.actions
                                .push(json!({"do": "write", "tag": r, "mode": mode}));
                        }
                        Err(u) => fx.lose(what, &u),
                    }
                }
                403 | 404 => {
                    for n in l.ints(0xA003) {
                        self.open_action(n, &mut fx, what, l.code == 404);
                    }
                }
                402 => {
                    for (slot, source) in l.scripts() {
                        let clicks = matches!(slot, 1 | 3);
                        if clicks && let Some(stmts) = expr::simple_statements(&source) {
                            let before = fx.actions.len();
                            for st in stmts {
                                match st {
                                    Simple::Write { tag, value } => match self.tag_ref(&tag) {
                                        Ok(r) => fx.actions.push(json!({"do": "write", "tag": r, "mode": "value", "value": num(value)})),
                                        Err(u) => fx.lose(what, &u),
                                    },
                                    Simple::Toggle { tag } => match self.tag_ref(&tag) {
                                        Ok(r) => fx.actions.push(json!({"do": "write", "tag": r, "mode": "toggle"})),
                                        Err(u) => fx.lose(what, &u),
                                    },
                                    Simple::Show(name) | Simple::Hide(name) if !self.ctx.by_name.contains_key(&name.to_ascii_lowercase()) => {
                                        fx.lose_reason(what, "missing_window", name, true);
                                    }
                                    Simple::Show(name) => {
                                        let n = self.ctx.by_name[&name.to_ascii_lowercase()];
                                        self.open_action(n as i32, &mut fx, what, false);
                                    }
                                    Simple::Hide(name) => {
                                        let n = self.ctx.by_name[&name.to_ascii_lowercase()];
                                        self.open_action(n as i32, &mut fx, what, true);
                                    }
                                    Simple::HideSelf => fx.actions.push(json!({"do": "close"})),
                                }
                            }
                            self.shared.actions_from_scripts += fx.actions.len() - before;
                            continue;
                        }
                        let name = format!("intouch_w{}_{id}_{li}_{slot}", self.number);
                        let origin = format!(
                            "window {}, part {id}, action script, event {slot}",
                            self.number
                        );
                        self.script_stub(name.clone(), &origin, &source);
                        if clicks {
                            fx.actions.push(json!({"do": "script", "script": name}));
                        }
                        fx.lose_reason(what, "script_stub", name, false);
                    }
                }
                608 => {
                    let tag = l.text(0x8009).unwrap_or_default();
                    match self.tag_ref(&tag) {
                        Ok(r) => {
                            let mut a = json!({"do": "input", "tag": r});
                            if let (Some(lo), Some(hi)) = (l.number(0x8017), l.number(0x8018))
                                && lo <= hi
                            {
                                a["min"] = num(lo);
                                a["max"] = num(hi);
                            }
                            if let Some(p) = l.text(0x8015) {
                                a["prompt"] = json!(p);
                            }
                            fx.actions.push(a);
                        }
                        Err(u) => fx.lose(what, &u),
                    }
                }
                609 => fx.lose_reason(what, "text_input", l.text(0x8009).unwrap_or_default(), true),
                610 => {
                    let tag = l.text(0x8009).unwrap_or_default();
                    match self.tag_ref(&tag) {
                        Ok(r) => fx.actions.push(
                            json!({"do": "write", "tag": r, "mode": "toggle", "confirm": true}),
                        ),
                        Err(u) => fx.lose(what, &u),
                    }
                }
                611 | 612 if part == "text" => match tr() {
                    Ok(e) => {
                        fx.bindings.insert("value".into(), expr_binding(e));
                        let f = if l.code == 611 {
                            value_format(o.text.as_deref().unwrap_or(""))
                        } else {
                            "%s".into()
                        };
                        fx.config.insert("format".into(), json!(f));
                    }
                    Err(u) => fx.lose(what, &u),
                },
                613 if part == "text" => match tr() {
                    Ok(e) => {
                        let on = l.raw(0x8012).map(cstr).unwrap_or_default();
                        let off = l.raw(0x8013).map(cstr).unwrap_or_default();
                        fx.bindings.insert(
                            "text".into(),
                            expr_binding(format!(
                                "({e}) ? \"{}\" : \"{}\"",
                                on.replace('\\', "\\\\").replace('"', "\\\""),
                                off.replace('\\', "\\\\").replace('"', "\\\"")
                            )),
                        );
                    }
                    Err(u) => fx.lose(what, &u),
                },
                483 => {}
                _ => fx.lose_reason(
                    what,
                    "unsupported_link",
                    format!("{what} on a {}", object_name(o.code)),
                    false,
                ),
            }
        }
        if fx.actions.len() > voltrus::screen_parts::MAX_ACTIONS {
            let n = fx.actions.len();
            fx.actions.truncate(voltrus::screen_parts::MAX_ACTIONS);
            fx.lose_reason(
                "actions",
                "unsupported_link",
                format!("{n} actions, kept 16"),
                false,
            );
        }
        fx
    }

    /// Bindings a part inherits from the groups around it.
    fn inherit(&self, inh: &Inherit, part: &str, fx: &mut Effects, b: [i32; 4]) {
        if !inh.visible.is_empty() {
            let mut all = inh.visible.clone();
            if let Some(own) = fx.bindings.get("visible").and_then(|b| b["expr"].as_str()) {
                all.push(own.to_string());
            }
            let e = if all.len() == 1 {
                all[0].clone()
            } else {
                all.iter()
                    .map(|e| format!("({e})"))
                    .collect::<Vec<_>>()
                    .join(" && ")
            };
            fx.bindings.insert("visible".into(), expr_binding(e));
        }
        let mut take = |key: &str, v: &Option<Value>| {
            if let Some(v) = v
                && !fx.bindings.contains_key(key)
            {
                fx.bindings.insert(key.into(), v.clone());
            }
        };
        match part {
            "shape" => {
                take("fill", &inh.fill);
                take("stroke", &inh.stroke);
            }
            "text" => take("color", &inh.color),
            _ => {}
        }
        take("blink", &inh.blink);
        take("offsetX", &inh.offset_x);
        take("offsetY", &inh.offset_y);
        if let Some((rot, cx, cy)) = &inh.rotate
            && !fx.bindings.contains_key("rotateBy")
        {
            let w = (b[2] - b[0]).max(1) as f64;
            let h = (b[3] - b[1]).max(1) as f64;
            fx.bindings.insert("rotateBy".into(), rot.clone());
            fx.config.insert(
                "originX".into(),
                json!(((cx - b[0] as f64) / w * 1000.0).round() / 1000.0),
            );
            fx.config.insert(
                "originY".into(),
                json!(((cy - b[1] as f64) / h * 1000.0).round() / 1000.0),
            );
        }
    }

    fn finish_part(
        &mut self,
        id: &str,
        ty: &str,
        b: [i32; 4],
        mut config: Map<String, Value>,
        mut fx: Effects,
        inh: &Inherit,
        what: &str,
    ) {
        self.inherit(inh, ty, &mut fx, b);
        if let Some(g) = &inh.group {
            config.insert("group".into(), json!(g));
        }
        for (k, v) in std::mem::take(&mut fx.config) {
            config.insert(k, v);
        }
        if !fx.actions.is_empty() {
            config.insert(
                "actions".into(),
                Value::Array(std::mem::take(&mut fx.actions)),
            );
        }
        if !fx.bindings.is_empty() {
            config.insert("bindings".into(), Value::Object(fx.bindings.clone()));
        }
        self.push(id, ty, b, config);
        self.record_losses(id, what, &fx, b, inh);
    }

    fn record_losses(&mut self, id: &str, what: &str, fx: &Effects, b: [i32; 4], inh: &Inherit) {
        let mut marked = false;
        for (link, reason, detail, visible) in &fx.losses {
            let visible = *visible && self.ctx.markers;
            self.report.losses.push(Loss {
                object: id.to_string(),
                what: format!("{what}: {link}"),
                reason,
                detail: detail.clone(),
                visible,
            });
            if visible && !marked {
                marked = true;
                let label = if detail.is_empty() {
                    (*reason).to_string()
                } else {
                    detail.clone()
                };
                self.marker(id, b, &format!("⚠ {label}"), inh);
            }
        }
    }

    /// A dashed outline and a small label over a part that lost a link.
    fn marker(&mut self, id: &str, b: [i32; 4], label: &str, inh: &Inherit) {
        let mut c = Map::new();
        c.insert("shape".into(), json!("rect"));
        c.insert("stroke".into(), json!(MARKER_STROKE));
        c.insert("strokeWidth".into(), json!(1));
        c.insert("dash".into(), json!("dash"));
        c.insert("fill".into(), json!("none"));
        c.insert("intouchMarker".into(), json!(true));
        if let Some(g) = &inh.group {
            c.insert("group".into(), json!(g));
        }
        self.push(&format!("{id}_mark"), "shape", b, c);
        let mut t = Map::new();
        t.insert("text".into(), json!(super::report::truncate(label, 40)));
        t.insert("fontSize".into(), json!(8));
        t.insert("color".into(), json!(MARKER_STROKE));
        t.insert("background".into(), json!("rgba(255, 255, 255, 0.8)"));
        t.insert("valign".into(), json!("top"));
        t.insert("intouchMarker".into(), json!(true));
        if let Some(g) = &inh.group {
            t.insert("group".into(), json!(g));
        }
        let lb = [b[0], b[1] - 10, b[0] + (b[2] - b[0]).clamp(40, 160), b[1]];
        self.push(&format!("{id}_mark_label"), "text", lb, t);
    }

    fn placeholder(&mut self, o: &Object, reason: &'static str, name: &str, inh: &Inherit) {
        let id = self.next_id();
        let Some(b) = bbox_of(o) else {
            self.report.dropped += 1;
            return;
        };
        self.report.objects += 1;
        self.report.placeholders += 1;
        let label = match reason {
            "alarm_wizard" => format!("Alarm grid ({name}): not converted"),
            "trend" => format!("Trend ({name}): not converted"),
            "activex" => format!("ActiveX {name}: not converted"),
            "windows_control" => format!("Windows control {name}: not converted"),
            "archestra_symbol" => format!("ArchestrA {name}: not converted"),
            _ => format!("{name}: not converted"),
        };
        let mut detail = name.to_string();
        if !o.pens.is_empty() {
            detail = format!("{name}; pens: {}", o.pens.join(", "));
        }
        self.report.losses.push(Loss {
            object: id.clone(),
            what: object_name(o.code).into(),
            reason,
            detail,
            visible: true,
        });
        let mut c = Map::new();
        c.insert("shape".into(), json!("rect"));
        c.insert("stroke".into(), json!(PLACEHOLDER_STROKE));
        c.insert("strokeWidth".into(), json!(1));
        c.insert("dash".into(), json!("dash"));
        c.insert("fill".into(), json!(PLACEHOLDER_FILL));
        c.insert("intouchPlaceholder".into(), json!(reason));
        let mut fx = Effects::default();
        self.inherit(inh, "group", &mut fx, b);
        if let Some(g) = &inh.group {
            c.insert("group".into(), json!(g));
        }
        if !fx.bindings.is_empty() {
            c.insert("bindings".into(), Value::Object(fx.bindings.clone()));
        }
        self.push(&id, "shape", b, c.clone());
        let mut t = Map::new();
        t.insert("text".into(), json!(super::report::truncate(&label, 80)));
        t.insert("fontSize".into(), json!(11));
        t.insert("color".into(), json!("#86198f"));
        t.insert("align".into(), json!("center"));
        t.insert("wrap".into(), json!(true));
        t.insert("intouchPlaceholder".into(), json!(reason));
        if let Some(g) = &inh.group {
            t.insert("group".into(), json!(g));
        }
        if !fx.bindings.is_empty() {
            t.insert("bindings".into(), Value::Object(fx.bindings));
        }
        self.push(&format!("{id}_label"), "text", b, t);
    }

    fn object(&mut self, o: &Object, inh: &Inherit) {
        match classify(o) {
            Kind::Placeholder(reason, name) => self.placeholder(o, reason, &name, inh),
            Kind::Container => self.container(o, inh),
            Kind::Leaf => self.leaf(o, inh),
        }
    }

    fn container(&mut self, o: &Object, inh: &Inherit) {
        let id = self.next_id();
        let b = bbox_of(o).unwrap_or([0, 0, 1, 1]);
        let fx = self.links(o, "group", &id, b);
        let mut child = inh.clone();
        if child.group.is_none() {
            self.groups += 1;
            child.group = Some(format!("g{}", self.groups));
        }
        if let Some(v) = fx.bindings.get("visible").and_then(|v| v["expr"].as_str()) {
            child.visible.push(v.to_string());
        }
        let pick = |k: &str| fx.bindings.get(k).cloned();
        child.fill = pick("fill").or(child.fill);
        child.stroke = pick("stroke").or(child.stroke);
        child.color = pick("color").or(child.color);
        child.blink = pick("blink").or(child.blink);
        child.offset_x = pick("offsetX").or(child.offset_x);
        child.offset_y = pick("offsetY").or(child.offset_y);
        let hit_inherit = child.clone();
        let mut fx = fx;
        // Rotation of the group: every member turns around the group's centre.
        if let Some(rot) = fx.bindings.remove("rotateBy") {
            let w = (b[2] - b[0]).max(1) as f64;
            let h = (b[3] - b[1]).max(1) as f64;
            let ox = fx
                .config
                .remove("originX")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5);
            let oy = fx
                .config
                .remove("originY")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5);
            child.rotate = Some((rot, b[0] as f64 + ox * w, b[1] as f64 + oy * h));
        }
        // A slider on the group: the clear rectangle is dragged, the members
        // follow the tag's value.
        if let Some(sl) = fx.config.get("slider") {
            let e = format!(
                "scale({}, {}, {}, 0, {})",
                expr::brace(sl["tag"].as_str().unwrap_or_default()),
                sl["min"],
                sl["max"],
                sl["travel"]
            );
            if sl["axis"] == "x" {
                child.offset_x = Some(expr_binding(e));
            } else {
                child.offset_y = Some(expr_binding(e));
            }
        }
        for c in &o.children {
            self.object(c, &child);
        }
        // Touch links on the group: a clear rectangle over it takes the clicks.
        let wants_hit = !fx.actions.is_empty() || fx.config.contains_key("slider");
        let losses = std::mem::take(&mut fx.losses);
        if wants_hit {
            let mut hit = Effects {
                actions: std::mem::take(&mut fx.actions),
                ..Default::default()
            };
            if let Some(d) = fx.bindings.get("disabled") {
                hit.bindings.insert("disabled".into(), d.clone());
            }
            if let Some(s) = fx.config.remove("slider") {
                hit.config.insert("slider".into(), s);
            }
            let mut c = Map::new();
            c.insert("shape".into(), json!("rect"));
            c.insert("stroke".into(), json!("none"));
            c.insert("strokeWidth".into(), json!(0));
            c.insert("fill".into(), json!(HIT_FILL));
            self.finish_part(
                &format!("{id}_hit"),
                "shape",
                b,
                c,
                hit,
                &hit_inherit,
                object_name(o.code),
            );
        }
        let fx = Effects {
            losses,
            ..Default::default()
        };
        self.record_losses(&id, object_name(o.code), &fx, b, &child);
    }

    fn leaf(&mut self, o: &Object, inh: &Inherit) {
        let id = self.next_id();
        let what = object_name(o.code);
        let Some(b) = bbox_of(o) else {
            self.report.dropped += 1;
            self.report.losses.push(Loss {
                object: id,
                what: what.into(),
                reason: "degenerate",
                detail: String::new(),
                visible: false,
            });
            return;
        };
        let (bw, bh) = self.bounds;
        if b[2] < 0 || b[3] < 0 || b[0] > bw || b[1] > bh {
            self.report.dropped += 1;
            self.report.losses.push(Loss {
                object: id,
                what: what.into(),
                reason: "outside_window",
                detail: format!("at {}, {}", b[0], b[1]),
                visible: false,
            });
            return;
        }
        let losses_before = self.report.losses.len();
        let mut c = Map::new();
        let pen = |c: &mut Map<String, Value>| match &o.pen {
            Some(p) if p.style == 5 => {
                c.insert("stroke".into(), json!("none"));
                c.insert("strokeWidth".into(), json!(0));
            }
            Some(p) => {
                c.insert("stroke".into(), json!(color(p.color)));
                c.insert("strokeWidth".into(), json!(p.width.max(1)));
                let dash = match p.style {
                    1 => "dash",
                    2 => "dot",
                    3 => "dash_dot",
                    4 => "dash_dot_dot",
                    _ => "solid",
                };
                if dash != "solid" {
                    c.insert("dash".into(), json!(dash));
                }
            }
            None => {}
        };
        let brush = |c: &mut Map<String, Value>| match &o.brush {
            Some(br) if br.style == 1 => {
                c.insert("fill".into(), json!("none"));
            }
            Some(br) => {
                c.insert("fill".into(), json!(color(br.color)));
            }
            None => {
                c.insert("fill".into(), json!("none"));
            }
        };
        match o.code {
            9 | 10 | 3 => {
                // InTouch clips a window's drawing to the window; a plain
                // rectangle running past it is cut to the window.
                let b = if o.code == 9 {
                    [
                        b[0].max(0),
                        b[1].max(0),
                        b[2].min(bw).max(b[0].max(0) + 1),
                        b[3].min(bh).max(b[1].max(0) + 1),
                    ]
                } else {
                    b
                };
                let shape = match o.code {
                    9 => "rect",
                    10 => "round_rect",
                    _ => "ellipse",
                };
                c.insert("shape".into(), json!(shape));
                if o.code == 10 {
                    let rx = o.radius.first().copied().unwrap_or(16) / 2;
                    let ry = o.radius.get(1).copied().unwrap_or(rx * 2) / 2;
                    c.insert("radius".into(), json!(rx.max(0)));
                    if ry != rx {
                        c.insert("radiusY".into(), json!(ry.max(0)));
                    }
                }
                pen(&mut c);
                brush(&mut c);
                let fx = self.links(o, "shape", &id, b);
                self.finish_part(&id, "shape", b, c, fx, inh, what);
            }
            5..=8 => {
                let pts: Vec<[i32; 2]> = match o.code {
                    5 | 6 => match (o.p1, o.p2) {
                        (Some(a), Some(z)) => vec![a, z],
                        _ => o.points.clone(),
                    },
                    _ => o.points.clone(),
                };
                let need = if o.code == 7 { 3 } else { 2 };
                if pts.len() < need {
                    self.report.dropped += 1;
                    self.report.losses.push(Loss {
                        object: id,
                        what: what.into(),
                        reason: "degenerate",
                        detail: format!("{} point(s)", pts.len()),
                        visible: false,
                    });
                    return;
                }
                let x0 = pts.iter().map(|p| p[0]).min().unwrap_or(0);
                let y0 = pts.iter().map(|p| p[1]).min().unwrap_or(0);
                let x1 = pts.iter().map(|p| p[0]).max().unwrap_or(0);
                let y1 = pts.iter().map(|p| p[1]).max().unwrap_or(0);
                let pb = [x0, y0, x1.max(x0 + 1), y1.max(y0 + 1)];
                let shape = match o.code {
                    7 => "polygon",
                    8 => "polyline",
                    _ => "line",
                };
                c.insert("shape".into(), json!(shape));
                let rel: Vec<Value> = pts
                    .iter()
                    .take(voltrus::screen_parts::MAX_POINTS)
                    .map(|p| json!([p[0] - x0, p[1] - y0]))
                    .collect();
                c.insert("points".into(), Value::Array(rel));
                pen(&mut c);
                if o.code == 7 {
                    brush(&mut c);
                } else {
                    c.insert("fill".into(), json!("none"));
                }
                let fx = self.links(o, "shape", &id, pb);
                self.finish_part(&id, "shape", pb, c, fx, inh, what);
            }
            13 => {
                self.text_config(o, &mut c);
                let fx = self.links(o, "text", &id, b);
                self.finish_part(&id, "text", b, c, fx, inh, what);
            }
            17 => {
                // Face and bevel, then the label that takes the clicks.
                let mut face = Map::new();
                face.insert("shape".into(), json!("rect"));
                face.insert("fill".into(), json!(BUTTON_FACE));
                face.insert("stroke".into(), json!("#808080"));
                face.insert("strokeWidth".into(), json!(1));
                let fx = self.links(o, "text", &id, b);
                let mut face_fx = Effects::default();
                for k in ["visible", "blink"] {
                    if let Some(v) = fx.bindings.get(k) {
                        face_fx.bindings.insert(k.into(), v.clone());
                    }
                }
                self.finish_part(&format!("{id}_face"), "shape", b, face, face_fx, inh, what);
                self.text_config(o, &mut c);
                c.insert("align".into(), json!("center"));
                c.insert("wrap".into(), json!(true));
                if !c.contains_key("color") {
                    c.insert("color".into(), json!("#000000"));
                }
                self.finish_part(&id, "text", b, c, fx, inh, what);
            }
            2 => {
                // A bitmap object without a picture draws nothing.
                if o.dib.as_ref().is_none_or(|d| d.is_empty()) {
                    self.report.dropped += 1;
                    self.report.losses.push(Loss {
                        object: id,
                        what: what.into(),
                        reason: "degenerate",
                        detail: "no picture".into(),
                        visible: false,
                    });
                    return;
                }
                let png = o.dib.as_deref().and_then(dib::to_png);
                let Some(png) = png else {
                    self.placeholder(o, "bitmap", "bitmap", inh);
                    return;
                };
                let hash = hex::encode(Sha256::digest(&png));
                self.shared.images.entry(hash.clone()).or_insert(png);
                self.shared.image_uses += 1;
                c.insert("image".into(), json!(hash));
                c.insert("fit".into(), json!("stretch"));
                c.insert("smooth".into(), json!(false));
                let fx = self.links(o, "image", &id, b);
                self.finish_part(&id, "image", b, c, fx, inh, what);
            }
            _ => {}
        }
        self.report.objects += 1;
        if self.report.losses.len() > losses_before {
            self.report.partial += 1;
        } else {
            self.report.converted += 1;
        }
    }

    fn text_config(&self, o: &Object, c: &mut Map<String, Value>) {
        c.insert("text".into(), json!(o.text.clone().unwrap_or_default()));
        if let Some(f) = &o.font {
            if !f.face.is_empty() {
                c.insert("fontFamily".into(), json!(f.face));
            }
            c.insert("fontSize".into(), json!(font_size(f.height)));
            let w = font_weight(f.weight);
            if w != "normal" {
                c.insert("fontWeight".into(), json!(w));
            }
            if f.italic {
                c.insert("italic".into(), json!(true));
            }
            if f.underline {
                c.insert("underline".into(), json!(true));
            }
        }
        if let Some(a) = o.align {
            c.insert(
                "align".into(),
                json!(["left", "center", "right"][a as usize]),
            );
        }
        if let Some(p) = &o.pen {
            c.insert("color".into(), json!(color(p.color)));
        }
    }
}

/// Convert one parsed window. Answers the `screens` entry and its report.
pub fn window(
    win: &Window,
    number: u32,
    screen_id: &str,
    ctx: &Ctx,
    shared: &mut Shared,
) -> (Value, WindowReport) {
    let width = win.width.clamp(40, 7680);
    let height = win.height.clamp(40, 7680);
    let mut b = Builder {
        ctx,
        shared,
        number,
        rows: Vec::new(),
        seq: 0,
        groups: 0,
        report: WindowReport {
            number,
            name: win.name.clone(),
            screen: screen_id.to_string(),
            kind: win.kind.as_str().into(),
            format: win.format,
            width: win.width,
            height: win.height,
            ..Default::default()
        },
        bounds: (win.width, win.height),
    };
    let mut settings = Map::new();
    settings.insert("kind".into(), json!(win.kind.as_str()));
    if let Some(bg) = win.background {
        settings.insert("background".into(), json!(color(bg)));
    }
    let (sx, sy) = match win.kind {
        WindowKind::Replace => (0, 0),
        _ => ((win.x - ctx.origin.0).max(0), (win.y - ctx.origin.1).max(0)),
    };
    if win.kind != WindowKind::Replace {
        settings.insert("titleBar".into(), json!(win.title_bar.unwrap_or(0) != 0));
        settings.insert("title".into(), json!(win.name));
    }
    settings.insert("z".into(), json!(0));
    b.rows.push(json!({
        "equipment_id": voltrus::screen_parts::SCREEN_ROW_ID,
        "equipment_type": voltrus::screen_parts::SCREEN_ROW_TYPE,
        "x": sx, "y": sy, "width": width, "height": height,
        "config": Value::Object(settings),
    }));

    for s in &win.scripts {
        let name = format!("intouch_w{number}_{}", s.when);
        let origin = format!(
            "window {number} \"{}\", {}{}",
            win.name,
            s.when.replace('_', " "),
            s.period_ms
                .map(|p| format!(", every {p} ms"))
                .unwrap_or_default()
        );
        b.script_stub(name.clone(), &origin, &s.source);
        b.report.losses.push(Loss {
            object: "window".into(),
            what: format!("window script ({})", s.when.replace('_', " ")),
            reason: "script_stub",
            detail: name,
            visible: false,
        });
    }

    let root = Inherit::default();
    for o in &win.objects {
        b.object(o, &root);
    }
    let screen = json!({
        "id": screen_id,
        "name": if win.name.is_empty() { format!("Window {number}") } else { win.name.clone() },
        "scada": {"equipment": b.rows},
    });
    (screen, b.report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_formats_come_from_the_text() {
        assert_eq!(value_format("####.##"), "%.2f");
        assert_eq!(value_format("#.0"), "%.1f");
        assert_eq!(value_format("####"), "%.0f");
        assert_eq!(value_format("#####Kg/h"), "%.0fKg/h");
        assert_eq!(value_format("##.# %"), "%.1f %%");
        assert_eq!(value_format("Value"), "%g");
    }

    #[test]
    fn fonts() {
        assert_eq!(font_size(-13), 13);
        assert_eq!(font_size(20), 17);
        assert_eq!(font_weight(700), "bold");
        assert_eq!(font_weight(400), "normal");
        assert_eq!(font_weight(0), "normal");
        assert_eq!(font_weight(900), "900");
    }
}
