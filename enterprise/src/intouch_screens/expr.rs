//! InTouch expressions and QuickScript statements → Voltrus binding
//! expressions and click actions.
//!
//! Expressions translate by rule: `AND OR NOT` → `&& || !`, `<>` → `!=`,
//! `=` → `==`, `MOD` → `%`, tag names → `{device/key}` through the tag
//! import's name map, `Tag.05` bit references → `bit({ref}, 5)` and a few
//! functions with a Voltrus twin. Anything else (system tags, dot fields,
//! typed `?d:` references, bitwise operators, other functions) is not
//! guessed: the translation fails with the reason, and the converter shows a
//! placeholder or reports the loss.

use std::collections::HashMap;

/// Why something did not translate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unmapped {
    /// A tag the name map does not know (not in the DBDump, or skipped by the tag import).
    UnknownTag(String),
    /// `$System` tags (`$AccessLevel`, `$Hour`, …).
    SystemTag(String),
    /// `?d:` / `?i:` / … typed references (wizard substitutions).
    TypedRef(String),
    /// A dot field other than a bit number (`.Alarm`, `.Name`, …).
    DotField(String),
    /// A function with no Voltrus twin.
    Function(String),
    /// An operator with no Voltrus twin (bitwise, shifts).
    Operator(String),
    /// The text does not parse.
    Syntax(String),
}

impl Unmapped {
    /// Report reason key.
    pub fn reason(&self) -> &'static str {
        match self {
            Unmapped::UnknownTag(_) => "unresolved_tag",
            Unmapped::SystemTag(_) => "system_tag",
            Unmapped::TypedRef(_) => "typed_reference",
            Unmapped::DotField(_) => "dot_field",
            Unmapped::Function(_) => "function",
            Unmapped::Operator(_) => "operator",
            Unmapped::Syntax(_) => "syntax",
        }
    }
    pub fn item(&self) -> &str {
        match self {
            Unmapped::UnknownTag(s)
            | Unmapped::SystemTag(s)
            | Unmapped::TypedRef(s)
            | Unmapped::DotField(s)
            | Unmapped::Function(s)
            | Unmapped::Operator(s)
            | Unmapped::Syntax(s) => s,
        }
    }
}

impl std::fmt::Display for Unmapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self {
            Unmapped::UnknownTag(_) => "tag not imported",
            Unmapped::SystemTag(_) => "InTouch system tag",
            Unmapped::TypedRef(_) => "typed reference",
            Unmapped::DotField(_) => "tag field",
            Unmapped::Function(_) => "function",
            Unmapped::Operator(_) => "operator",
            Unmapped::Syntax(_) => "unreadable expression",
        };
        write!(f, "{what}: {}", self.item())
    }
}

/// What the tag import knows about one InTouch tag.
#[derive(Debug, Clone, Default)]
pub struct TagInfo {
    /// Voltrus ref `device/key`.
    pub reference: String,
    /// The InTouch name as written in the DBDump.
    pub name: String,
    pub comment: String,
    pub unit: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// InTouch tag name (lower case) → what the tag import made of it.
#[derive(Debug, Clone, Default)]
pub struct NameMap {
    tags: HashMap<String, TagInfo>,
}

impl NameMap {
    pub fn insert(&mut self, intouch_name: &str, reference: String) {
        self.insert_info(TagInfo {
            reference,
            name: intouch_name.trim().to_string(),
            ..Default::default()
        });
    }
    pub fn insert_info(&mut self, info: TagInfo) {
        self.tags
            .entry(info.name.trim().to_ascii_lowercase())
            .or_insert(info);
    }
    pub fn info(&self, name: &str) -> Option<&TagInfo> {
        self.tags.get(&name.trim().to_ascii_lowercase())
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.info(name).map(|t| t.reference.as_str())
    }
    pub fn len(&self) -> usize {
        self.tags.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }
    /// A tag name → `device/key`, or why not. A typed wizard reference
    /// (`?d:Name`) resolves when `Name` is a tag.
    pub fn resolve(&self, name: &str) -> Result<String, Unmapped> {
        let name = name.trim();
        if let Some(rest) = typed_base(name) {
            return self
                .get(rest)
                .map(str::to_string)
                .ok_or_else(|| Unmapped::TypedRef(name.into()));
        }
        if name.starts_with('$') {
            return Err(Unmapped::SystemTag(name.into()));
        }
        // SuperTag members are named `Parent\Member` in the DBDump.
        if let Some(r) = self.get(name) {
            return Ok(r.to_string());
        }
        if name.contains('.') {
            return Err(Unmapped::DotField(name.into()));
        }
        self.get(name)
            .map(str::to_string)
            .ok_or_else(|| Unmapped::UnknownTag(name.into()))
    }
}

/// `?d:Name` → `Name` (a plain name only).
fn typed_base(name: &str) -> Option<&str> {
    let b = name.as_bytes();
    if b.len() > 3 && b[0] == b'?' && b[2] == b':' {
        let rest = &name[3..];
        if !rest.contains(['.', '\\']) {
            return Some(rest);
        }
        return Some("");
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(String),
    Str(String),
    /// An identifier, with its `?x:` prefix and dot / backslash parts.
    Id(String),
    Op(String),
    LParen,
    RParen,
    Comma,
}

fn tokens(src: &str) -> Result<Vec<Tok>, Unmapped> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let ident_start = |ch: char| ch.is_ascii_alphabetic() || ch == '_' || ch == '$';
    let ident_char =
        |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '#' | '!' | '@');
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '{' {
            // comment
            while i < c.len() && c[i] != '}' {
                i += 1;
            }
            i += 1;
        } else if ch == '"' {
            let mut s = String::new();
            i += 1;
            while i < c.len() && c[i] != '"' {
                s.push(c[i]);
                i += 1;
            }
            if i >= c.len() {
                return Err(Unmapped::Syntax(src.into()));
            }
            i += 1;
            out.push(Tok::Str(s));
        } else if ch.is_ascii_digit()
            || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            let mut s = String::new();
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                s.push(c[i]);
                i += 1;
            }
            if i < c.len() && matches!(c[i], 'e' | 'E') {
                let mut j = i + 1;
                if j < c.len() && matches!(c[j], '+' | '-') {
                    j += 1;
                }
                if j < c.len() && c[j].is_ascii_digit() {
                    s.push('e');
                    s.extend(&c[i + 1..j]);
                    i = j;
                    while i < c.len() && c[i].is_ascii_digit() {
                        s.push(c[i]);
                        i += 1;
                    }
                }
            }
            if s.parse::<f64>().is_err() {
                return Err(Unmapped::Syntax(src.into()));
            }
            out.push(Tok::Num(s));
        } else if ch == '?' && c.get(i + 2) == Some(&':') {
            let mut s: String = c[i..i + 3].iter().collect();
            i += 3;
            while i < c.len() && (ident_char(c[i]) || c[i] == '.' || c[i] == '\\') {
                s.push(c[i]);
                i += 1;
            }
            out.push(Tok::Id(s));
        } else if ident_start(ch) {
            let mut s = String::new();
            while i < c.len()
                && (ident_char(c[i])
                    || ((c[i] == '.' || c[i] == '\\')
                        && c.get(i + 1)
                            .is_some_and(|n| n.is_ascii_alphanumeric() || *n == '_' || *n == '$')))
            {
                s.push(c[i]);
                i += 1;
            }
            out.push(Tok::Id(s));
        } else if ch == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if ch == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if ch == ',' {
            out.push(Tok::Comma);
            i += 1;
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let op = match two.as_str() {
                "<>" | "<=" | ">=" | "==" | "**" => two,
                _ => ch.to_string(),
            };
            if !matches!(
                op.as_str(),
                "<>" | "<="
                    | ">="
                    | "=="
                    | "**"
                    | "+"
                    | "-"
                    | "*"
                    | "/"
                    | "<"
                    | ">"
                    | "="
                    | "&"
                    | "|"
                    | "^"
                    | "~"
            ) {
                return Err(Unmapped::Syntax(src.into()));
            }
            i += op.chars().count();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

/// Functions with a Voltrus twin: (InTouch name, Voltrus name, arity).
const FUNCTIONS: &[(&str, &str)] = &[("abs", "abs"), ("int", "floor"), ("trunc", "floor")];

/// Translate an InTouch expression into a Voltrus binding expression.
pub fn translate(src: &str, names: &NameMap) -> Result<String, Unmapped> {
    let toks = tokens(src)?;
    if toks.is_empty() {
        return Err(Unmapped::Syntax(src.into()));
    }
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let next_is_paren = matches!(toks.get(i + 1), Some(Tok::LParen));
        match t {
            Tok::Num(n) => out.push_str(n),
            Tok::Str(s) => {
                out.push('"');
                out.push_str(&s.replace('\\', "\\\\").replace('"', "\\\""));
                out.push('"');
            }
            Tok::LParen => {
                depth += 1;
                out.push('(');
            }
            Tok::RParen => {
                depth -= 1;
                if depth < 0 {
                    return Err(Unmapped::Syntax(src.into()));
                }
                out.push(')');
            }
            Tok::Comma => out.push_str(", "),
            Tok::Op(op) => {
                let v = match op.as_str() {
                    "<>" => " != ",
                    "=" | "==" => " == ",
                    "<=" | ">=" | "<" | ">" | "+" | "*" | "/" => {
                        out.push(' ');
                        out.push_str(op);
                        out.push(' ');
                        i += 1;
                        continue;
                    }
                    "-" => " - ",
                    other => return Err(Unmapped::Operator(other.into())),
                };
                out.push_str(v);
            }
            Tok::Id(id) => {
                let upper = id.to_ascii_uppercase();
                match upper.as_str() {
                    "AND" => out.push_str(" && "),
                    "OR" => out.push_str(" || "),
                    "NOT" => out.push('!'),
                    "MOD" => out.push_str(" % "),
                    "TRUE" | "ON" => out.push('1'),
                    "FALSE" | "OFF" => out.push('0'),
                    "XOR" | "SHL" | "SHR" => return Err(Unmapped::Operator(id.clone())),
                    _ if next_is_paren => {
                        let lower = id.to_ascii_lowercase();
                        let Some((_, v)) = FUNCTIONS.iter().find(|(n, _)| *n == lower) else {
                            return Err(Unmapped::Function(id.clone()));
                        };
                        out.push_str(v);
                    }
                    _ => out.push_str(&reference(id, names)?),
                }
            }
        }
        i += 1;
    }
    if depth != 0 {
        return Err(Unmapped::Syntax(src.into()));
    }
    let out = out.replace("  ", " ").trim().to_string();
    if out.len() > 2000 {
        return Err(Unmapped::Syntax("expression too long".into()));
    }
    Ok(out)
}

/// One identifier in an expression → `{ref}` or `bit({ref}, n)`.
fn reference(id: &str, names: &NameMap) -> Result<String, Unmapped> {
    if let Some((base, field)) = id.split_once('.')
        && !base.starts_with('$')
        && !field.contains(['.', '\\'])
    {
        let base_name = typed_base(base).unwrap_or(base);
        if field.len() <= 2 && field.chars().all(|c| c.is_ascii_digit()) {
            let bit: u32 = field.parse().map_err(|_| Unmapped::DotField(id.into()))?;
            if bit > 31 {
                return Err(Unmapped::DotField(id.into()));
            }
            let r = names.resolve(base)?;
            return Ok(format!("bit({}, {bit})", brace(&r)));
        }
        // Fields the DBDump holds become constants.
        if let Some(t) = names.info(base_name) {
            let text = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
            let n = |v: Option<f64>| {
                v.map(|v| {
                    if v.fract() == 0.0 {
                        format!("{}", v as i64)
                    } else {
                        v.to_string()
                    }
                })
            };
            let c = match field.to_ascii_lowercase().as_str() {
                "engunits" => Some(text(&t.unit)),
                "name" | "tagname" => Some(text(&t.name)),
                "comment" => Some(text(&t.comment)),
                "mineu" | "minrange" | "minvalue" => n(t.min),
                "maxeu" | "maxrange" | "maxvalue" => n(t.max),
                _ => None,
            };
            if let Some(c) = c {
                return Ok(c);
            }
        }
        return Err(Unmapped::DotField(id.into()));
    }
    Ok(brace(&names.resolve(id)?))
}

/// `device/key` → `{device/key}`, escaping `}` and `\`.
pub fn brace(r: &str) -> String {
    format!("{{{}}}", r.replace('\\', "\\\\").replace('}', "\\}"))
}

/// Every identifier an expression or script names as a tag (for the report).
pub fn tag_names(src: &str) -> Vec<String> {
    let Ok(toks) = tokens(&src.replace(';', " ")) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if let Tok::Id(id) = t {
            let upper = id.to_ascii_uppercase();
            if matches!(toks.get(i + 1), Some(Tok::LParen)) || KEYWORDS.contains(&upper.as_str()) {
                continue;
            }
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
    }
    out
}

const KEYWORDS: &[&str] = &[
    "IF",
    "THEN",
    "ELSE",
    "ENDIF",
    "ELSEIF",
    "FOR",
    "TO",
    "NEXT",
    "STEP",
    "EXIT",
    "WHILE",
    "DIM",
    "AS",
    "INTEGER",
    "REAL",
    "DISCRETE",
    "MESSAGE",
    "AND",
    "OR",
    "NOT",
    "MOD",
    "SHL",
    "SHR",
    "XOR",
    "CALL",
    "RETURN",
    "TRUE",
    "FALSE",
    "ON",
    "OFF",
    "SHOW",
    "HIDE",
    "HIDESELF",
    "SHOWAT",
    "SHOWTOPLEFT",
    "SHOWHOME",
    "SHOWPREV",
    "STARTAPP",
    "PRINTWINDOW",
    "CLOSEWINDOW",
    "PLAYSOUND",
];

/// A QuickScript statement that maps onto a click action.
#[derive(Debug, Clone, PartialEq)]
pub enum Simple {
    /// `Tag = constant`
    Write { tag: String, value: f64 },
    /// `Tag = NOT Tag`
    Toggle { tag: String },
    /// `Show "Window"`
    Show(String),
    /// `Hide "Window"`
    Hide(String),
    /// `HideSelf`
    HideSelf,
}

/// The statements of a script when every one of them is simple; `None` when
/// the script has any logic (it stays a script stub).
pub fn simple_statements(src: &str) -> Option<Vec<Simple>> {
    // Comments out, then statements split on `;` and line ends.
    let mut clean = String::new();
    let mut in_comment = false;
    let mut in_str = false;
    for ch in src.chars() {
        match ch {
            '"' if !in_comment => {
                in_str = !in_str;
                clean.push(ch);
            }
            '{' if !in_str => in_comment = true,
            '}' if !in_str && in_comment => in_comment = false,
            _ if in_comment => {}
            _ => clean.push(ch),
        }
    }
    let mut out = Vec::new();
    for stmt in clean.split([';', '\n', '\r']) {
        let s = stmt.trim();
        if s.is_empty() {
            continue;
        }
        out.push(simple(s)?);
    }
    (!out.is_empty()).then_some(out)
}

fn quoted(s: &str) -> Option<String> {
    let s = s
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.contains('"')).then(|| inner.to_string())
}

fn simple(s: &str) -> Option<Simple> {
    let lower = s.to_ascii_lowercase();
    if lower == "hideself" || lower == "hideself()" {
        return Some(Simple::HideSelf);
    }
    for (kw, show) in [("show", true), ("hide", false)] {
        if let Some(rest) = lower.strip_prefix(kw)
            && rest.starts_with([' ', '"', '('])
        {
            let name = quoted(&s[kw.len()..])?;
            return Some(if show {
                Simple::Show(name)
            } else {
                Simple::Hide(name)
            });
        }
    }
    let (lhs, rhs) = s.split_once('=')?;
    let (lhs, rhs) = (lhs.trim(), rhs.trim());
    if rhs.starts_with('=') || lhs.ends_with(['<', '>', '!']) {
        return None;
    }
    let toks = tokens(lhs).ok()?;
    let [Tok::Id(tag)] = toks.as_slice() else {
        return None;
    };
    if KEYWORDS.contains(&tag.to_ascii_uppercase().as_str()) {
        return None;
    }
    let rt = tokens(rhs).ok()?;
    let value = match rt.as_slice() {
        [Tok::Num(n)] => n.parse().ok()?,
        [Tok::Op(m), Tok::Num(n)] if m == "-" => -n.parse::<f64>().ok()?,
        [Tok::Id(k)] if matches!(k.to_ascii_uppercase().as_str(), "ON" | "TRUE") => 1.0,
        [Tok::Id(k)] if matches!(k.to_ascii_uppercase().as_str(), "OFF" | "FALSE") => 0.0,
        [Tok::Id(not), Tok::Id(t2)]
            if not.eq_ignore_ascii_case("not") && t2.eq_ignore_ascii_case(tag) =>
        {
            return Some(Simple::Toggle { tag: tag.clone() });
        }
        _ => return None,
    };
    Some(Simple::Write {
        tag: tag.clone(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> NameMap {
        let mut m = NameMap::default();
        m.insert("PumpRun", "plc1/pumprun".into());
        m.insert("Level_1", "plc1/level_1".into());
        m.insert("Mode", "internal/mode".into());
        m
    }

    #[test]
    fn expressions_translate_by_rule() {
        let n = names();
        assert_eq!(translate("PumpRun", &n).unwrap(), "{plc1/pumprun}");
        assert_eq!(
            translate("pumprun AND NOT Mode <> 2", &n).unwrap(),
            "{plc1/pumprun} && !{internal/mode} != 2"
        );
        assert_eq!(
            translate("Level_1 >= 80.5 OR Mode = 1", &n).unwrap(),
            "{plc1/level_1} >= 80.5 || {internal/mode} == 1"
        );
        assert_eq!(
            translate("Mode.03 == 1", &n).unwrap(),
            "bit({internal/mode}, 3) == 1"
        );
        assert_eq!(
            translate("Abs(Level_1 - 3) > 1 {note}", &n).unwrap(),
            "abs({plc1/level_1} - 3) > 1"
        );
        assert_eq!(
            translate("Level_1 MOD 2", &n).unwrap(),
            "{plc1/level_1} % 2"
        );
        let mut n = n;
        n.insert_info(TagInfo {
            reference: "plc1/tt_1".into(),
            name: "TT_1".into(),
            comment: "Feed \"temp\"".into(),
            unit: "°C".into(),
            min: Some(0.0),
            max: Some(150.5),
        });
        assert_eq!(translate("TT_1.EngUnits", &n).unwrap(), "\"°C\"");
        assert_eq!(
            translate("TT_1.Comment", &n).unwrap(),
            "\"Feed \\\"temp\\\"\""
        );
        assert_eq!(
            translate("TT_1.MaxEU - TT_1.MinEU", &n).unwrap(),
            "150.5 - 0"
        );
        assert_eq!(
            translate("TT_1.Unack", &n).unwrap_err().reason(),
            "dot_field"
        );
        n.insert("Skid1\\Run", "plc1/skid1_run".into());
        assert_eq!(
            translate("Skid1\\Run == 1", &n).unwrap(),
            "{plc1/skid1_run} == 1"
        );
        assert_eq!(
            translate("Skid1\\Stop", &n).unwrap_err().reason(),
            "unresolved_tag"
        );
    }

    #[test]
    fn what_does_not_translate_says_why() {
        let n = names();
        assert_eq!(
            translate("$AccessLevel > 5", &n),
            Err(Unmapped::SystemTag("$AccessLevel".into()))
        );
        assert_eq!(
            translate("Ghost > 1", &n),
            Err(Unmapped::UnknownTag("Ghost".into()))
        );
        assert_eq!(
            translate("?d:Valve == 1", &n).unwrap_err().reason(),
            "typed_reference"
        );
        assert_eq!(
            translate("?d:Mode == 1", &n).unwrap(),
            "{internal/mode} == 1"
        );
        assert_eq!(
            translate("PumpRun.Alarm", &n).unwrap_err().reason(),
            "dot_field"
        );
        assert_eq!(
            translate("StringLen(\"a\")", &n).unwrap_err().reason(),
            "function"
        );
        assert_eq!(translate("Mode & 4", &n).unwrap_err().reason(), "operator");
        assert_eq!(translate("(Mode", &n).unwrap_err().reason(), "syntax");
        assert_eq!(translate("", &n).unwrap_err().reason(), "syntax");
    }

    #[test]
    fn simple_scripts_become_actions() {
        assert_eq!(
            simple_statements("PumpRun = 1;\r\nShow \"Pump Detail\";\n{comment; with = sign}")
                .unwrap(),
            vec![
                Simple::Write {
                    tag: "PumpRun".into(),
                    value: 1.0
                },
                Simple::Show("Pump Detail".into())
            ]
        );
        assert_eq!(
            simple_statements("Mode = -2.5; HideSelf;").unwrap().len(),
            2
        );
        assert_eq!(
            simple_statements("PumpRun = NOT PumpRun;").unwrap(),
            vec![Simple::Toggle {
                tag: "PumpRun".into()
            }]
        );
        assert_eq!(
            simple_statements("Hide \"Menu\";").unwrap(),
            vec![Simple::Hide("Menu".into())]
        );
        assert!(simple_statements("IF Mode == 1 THEN PumpRun = 1; ENDIF;").is_none());
        assert!(simple_statements("Mode = Level_1 * 2;").is_none());
        assert!(simple_statements("LogMessage(\"x\");").is_none());
        assert!(simple_statements("  ").is_none());
    }

    #[test]
    fn tag_names_skip_keywords_and_functions() {
        assert_eq!(
            tag_names("IF Abs(Level_1) > 2 AND $Hour < 3 THEN Mode = 1; ENDIF; {Ghost}"),
            vec!["Level_1", "$Hour", "Mode"]
        );
    }
}
