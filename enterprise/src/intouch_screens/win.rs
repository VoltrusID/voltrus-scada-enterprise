//! Reader for InTouch WindowMaker window files (`winNNNNN.win`).
//!
//! The file is a flat stream of little-endian records. A marker is
//! `len=12 | tag | kind=0`; a property is `len | tag | kind=1 | datalen | tag |
//! data | pad`, where `len` covers the whole record, so records this reader
//! does not know are skipped. Two properties carry a payload after the record:
//! `0x00D0` (an embedded bitmap: the value is the byte count of a Windows DIB
//! that follows) and `0x00E2` (a wizard or ActiveX class name followed by
//! `magic | size | size bytes` of private state).
//!
//! Block markers: `0x32` file start, header properties, `0x34` object list
//! (window scripts first), objects, `0x33` object list end, `0x00` file end.
//! An object is `0x2A` leaf / `0x2B` cell / `0x2C` symbol or wizard, closed by
//! `0x2F` / `0x2E` / `0x30`; its animation links follow as `0x31 (0x8001 …
//! 0x800E)* 0x800F`. Pens, brushes and fonts are the Windows `LOGPEN`,
//! `LOGBRUSH` and `LOGFONTA` structures. Colours are `COLORREF` (`0x00BBGGRR`).

use std::collections::BTreeMap;

#[derive(Debug)]
pub enum FormatError {
    Bad(String),
}

impl std::error::Error for FormatError {}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatError::Bad(m) => f.write_str(m),
        }
    }
}

fn bad<T>(m: impl Into<String>) -> Result<T, FormatError> {
    Err(FormatError::Bad(m.into()))
}

/// One record: tag, and the value of a property (`None` for a marker).
#[derive(Debug, Clone)]
struct Rec {
    tag: u32,
    value: Option<Vec<u8>>,
    /// The DIB after a `0x00D0` record, the private blob after `0x00E2`.
    extra: Option<Vec<u8>>,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn records(b: &[u8]) -> Result<Vec<Rec>, FormatError> {
    let mut out = Vec::new();
    let n = b.len();
    let mut o = 0usize;
    while o + 12 <= n {
        let len = u32_at(b, o) as usize;
        let tag = u32_at(b, o + 4);
        let kind = u32_at(b, o + 8);
        if len < 12 || o + len > n {
            return bad(format!("bad record length at 0x{o:x}"));
        }
        if kind == 0 {
            if len != 12 {
                return bad(format!("marker with length {len} at 0x{o:x}"));
            }
            out.push(Rec {
                tag,
                value: None,
                extra: None,
            });
            o += 12;
            continue;
        }
        if kind != 1 || len < 20 {
            return bad(format!("unknown record kind {kind} at 0x{o:x}"));
        }
        let dl = u32_at(b, o + 12) as usize;
        let tag2 = u32_at(b, o + 16);
        if tag2 != tag || 20 + dl > len {
            return bad(format!("inconsistent record at 0x{o:x}"));
        }
        let value = b[o + 20..o + 20 + dl].to_vec();
        o += len;
        let mut extra = None;
        if tag == 0xD0 {
            if value.len() < 4 {
                return bad("short bitmap record");
            }
            let size = u32_at(&value, 0) as usize;
            if o + size > n {
                return bad("bitmap runs past the end of the file");
            }
            extra = Some(b[o..o + size].to_vec());
            o += size;
        } else if tag == 0xE2 {
            if o + 8 > n {
                return bad("wizard state header past the end");
            }
            let size = u32_at(b, o + 4) as usize;
            if o + 8 + size > n {
                return bad("wizard state past the end");
            }
            extra = Some(b[o + 8..o + 8 + size].to_vec());
            o += 8 + size;
        }
        out.push(Rec {
            tag,
            value: Some(value),
            extra,
        });
    }
    if o != n {
        return bad(format!("{} trailing bytes", n - o));
    }
    Ok(out)
}

pub fn i32_of(v: &[u8]) -> Option<i32> {
    (v.len() == 4).then(|| i32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

/// A C string in the Windows ANSI code page (cp1252 for these files).
pub fn cstr(v: &[u8]) -> String {
    let end = v.iter().position(|&c| c == 0).unwrap_or(v.len());
    v[..end].iter().map(|&c| cp1252(c)).collect()
}

fn cp1252(c: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match c {
        0x80..=0x9F => HIGH[(c - 0x80) as usize],
        _ => c as char,
    }
}

/// A number field: an 8-byte double, or a number written as text (short
/// values are stored as text, e.g. `"-10"` in four bytes).
pub fn number_of(v: &[u8]) -> Option<f64> {
    let text = cstr(v);
    let t = text.trim();
    let looks_text = !t.is_empty()
        && v.contains(&0)
        && t.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E' | ' '));
    if looks_text {
        return t.parse().ok();
    }
    if v.len() == 8 {
        let d = f64::from_le_bytes(v.try_into().ok()?);
        return d.is_finite().then_some(d);
    }
    None
}

/// `COLORREF` → `#rrggbb`.
pub fn color(c: i32) -> String {
    let c = c as u32 & 0xFF_FFFF;
    format!(
        "#{:02x}{:02x}{:02x}",
        c & 0xFF,
        (c >> 8) & 0xFF,
        (c >> 16) & 0xFF
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    Replace,
    Overlay,
    Popup,
}

impl WindowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            WindowKind::Replace => "replace",
            WindowKind::Overlay => "overlay",
            WindowKind::Popup => "popup",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Pen {
    /// 0 solid, 1 dash, 2 dot, 3 dash-dot, 4 dash-dot-dot, 5 none.
    pub style: i32,
    pub width: i32,
    pub color: i32,
}

#[derive(Debug, Clone, Default)]
pub struct Brush {
    /// 0 solid, 1 hollow, 2 hatched.
    pub style: i32,
    pub color: i32,
}

#[derive(Debug, Clone, Default)]
pub struct Font {
    pub face: String,
    pub height: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
}

fn logfont(v: &[u8]) -> Option<Font> {
    if v.len() < 28 {
        return None;
    }
    let i = |o: usize| i32::from_le_bytes([v[o], v[o + 1], v[o + 2], v[o + 3]]);
    Some(Font {
        height: i(0),
        weight: i(16),
        italic: v[20] != 0,
        underline: v[21] != 0,
        face: cstr(&v[28..v.len().min(60)]),
    })
}

/// One animation link: its code and its fields in file order (tag, raw value).
#[derive(Debug, Clone, Default)]
pub struct Link {
    pub code: i32,
    pub fields: Vec<(u32, Vec<u8>)>,
}

impl Link {
    pub fn raw(&self, tag: u32) -> Option<&[u8]> {
        self.fields
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, v)| v.as_slice())
    }
    pub fn text(&self, tag: u32) -> Option<String> {
        self.raw(tag).map(cstr).filter(|s| !s.trim().is_empty())
    }
    pub fn int(&self, tag: u32) -> Option<i32> {
        self.raw(tag).and_then(i32_of)
    }
    pub fn ints(&self, tag: u32) -> Vec<i32> {
        self.fields
            .iter()
            .filter(|(t, _)| *t == tag)
            .filter_map(|(_, v)| i32_of(v))
            .collect()
    }
    pub fn number(&self, tag: u32) -> Option<f64> {
        self.raw(tag).and_then(number_of)
    }
    pub fn numbers(&self, tag: u32) -> Vec<f64> {
        self.fields
            .iter()
            .filter(|(t, _)| *t == tag)
            .filter_map(|(_, v)| number_of(v))
            .collect()
    }
    /// Expression (`0x8004`) or tag (`0x8009`) source text.
    pub fn expr(&self) -> Option<String> {
        self.text(0x8004).or_else(|| self.text(0x8009))
    }
    /// Action scripts with their event slot (1-based position among the
    /// `0x803C` event records before the script text): 1 on press, 2 while
    /// pressed, 3 on release; the others are other mouse events.
    pub fn scripts(&self) -> Vec<(usize, String)> {
        let mut slot = 0;
        let mut out = Vec::new();
        for (t, v) in &self.fields {
            match *t {
                0x803C => slot += 1,
                0x800D => {
                    let s = cstr(v);
                    if !s.trim().is_empty() {
                        out.push((slot.max(1), s));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct Object {
    /// `0x2D`: 2 bitmap, 3 ellipse, 4 symbol, 5 H/V line, 6 line, 7 polygon,
    /// 8 polyline, 9 rectangle, 10 rounded rectangle, 12 cell, 13 text, 14
    /// real-time trend, 16 historical trend, 17 button, 18/21 legacy wizard
    /// or ActiveX, 19 wizard, 20 ActiveX wrapper, 24 ArchestrA symbol.
    pub code: i32,
    /// Left, top, right, bottom.
    pub bbox: Option<[i32; 4]>,
    pub p1: Option<[i32; 2]>,
    pub p2: Option<[i32; 2]>,
    pub points: Vec<[i32; 2]>,
    pub radius: Vec<i32>,
    pub pen: Option<Pen>,
    pub brush: Option<Brush>,
    pub font: Option<Font>,
    pub text: Option<String>,
    pub align: Option<i32>,
    pub dib: Option<Vec<u8>>,
    pub class: Option<String>,
    /// Named wizard properties (name, text value).
    pub props: Vec<(String, String)>,
    /// Trend pen expressions.
    pub pens: Vec<String>,
    pub symbol_ref: Option<String>,
    pub children: Vec<Object>,
    pub links: Vec<Link>,
}

impl Object {
    /// Every object below this one, depth first.
    pub fn walk<'a>(&'a self, out: &mut Vec<&'a Object>) {
        for c in &self.children {
            out.push(c);
            c.walk(out);
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowScript {
    /// `on_show`, `while_showing`, `on_hide`.
    pub when: &'static str,
    pub source: String,
    pub period_ms: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct Window {
    /// Format generation (`0x3C`), e.g. 2018 or 2170.
    pub format: Option<i32>,
    pub name: String,
    pub comment: String,
    pub kind: WindowKind,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub background: Option<i32>,
    pub title_bar: Option<i32>,
    pub scripts: Vec<WindowScript>,
    pub objects: Vec<Object>,
    /// Records this reader skipped, by place and tag.
    pub unknown: BTreeMap<String, usize>,
}

struct Reader {
    recs: Vec<Rec>,
    pos: usize,
    unknown: BTreeMap<String, usize>,
}

impl Reader {
    fn peek(&self) -> Option<&Rec> {
        self.recs.get(self.pos)
    }
    fn next(&mut self) -> Result<Rec, FormatError> {
        let r = self
            .recs
            .get(self.pos)
            .cloned()
            .ok_or_else(|| FormatError::Bad("unexpected end of file".into()))?;
        self.pos += 1;
        Ok(r)
    }
    fn unknown(&mut self, k: String) {
        *self.unknown.entry(k).or_insert(0) += 1;
    }

    fn links(&mut self) -> Result<Vec<Link>, FormatError> {
        let mut out = Vec::new();
        loop {
            let r = self.next()?;
            match (r.tag, &r.value) {
                (0x800F, None) => return Ok(out),
                (0x8001, None) => {}
                _ => return bad("expected an animation link"),
            }
            let mut link = Link::default();
            loop {
                let r = self.next()?;
                let Some(v) = r.value else {
                    if r.tag == 0x800E {
                        break;
                    }
                    if r.tag != 0xA000 {
                        self.unknown(format!("link-block:{:04x}", r.tag));
                    }
                    continue;
                };
                match r.tag {
                    0x8002 => link.code = i32_of(&v).unwrap_or(0),
                    // compiled code of the expression or script text
                    0x802B..=0x802D | 0x8003 => {}
                    t => link.fields.push((t, v)),
                }
            }
            out.push(link);
        }
    }

    fn props(&mut self, node: &mut Object, r: &Rec) {
        let Some(v) = &r.value else { return };
        let ints = |v: &[u8]| -> Vec<i32> {
            v.as_chunks::<4>().0.iter()
                .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        match r.tag {
            0x2D => node.code = i32_of(v).unwrap_or(-1),
            0x35 if v.len() == 16 => {
                let a = ints(v);
                node.pen = Some(Pen {
                    style: a[0],
                    width: a[1],
                    color: a[3],
                });
            }
            0x36 if v.len() == 12 => {
                let a = ints(v);
                node.brush = Some(Brush {
                    style: a[0],
                    color: a[1],
                });
            }
            0x37 | 0x115 if v.len() == 16 => {
                let a = ints(v);
                node.bbox = Some([a[0], a[1], a[2], a[3]]);
            }
            0x38 if v.len() == 8 => {
                let a = ints(v);
                node.p1 = Some([a[0], a[1]]);
            }
            0x39 if v.len() == 8 => {
                let a = ints(v);
                node.p2 = Some([a[0], a[1]]);
            }
            0x26 => {}
            0x27 if v.len() == 8 => {
                let a = ints(v);
                node.points.push([a[0], a[1]]);
            }
            0x28 | 0x29 if v.len() == 4 => node.radius.push(i32_of(v).unwrap_or(0)),
            0x23 | 0x13C => node.font = logfont(v),
            0x25 => node.text = Some(cstr(v)),
            0x24 => {
                // other values seen are uninitialised bytes
                if let Some(a @ 0..=2) = i32_of(v) {
                    node.align = Some(a);
                }
            }
            0xD0 => node.dib = r.extra.clone(),
            0xE2 => {
                node.class = Some(cstr(v));
                if let Some(blob) = &r.extra {
                    node.props.extend(
                        printable_runs(blob, 4)
                            .into_iter()
                            .take(50)
                            .map(|s| (String::new(), s)),
                    );
                }
            }
            0x111 => node.class = Some(cstr(v)),
            0x112 => {
                let name = if v.len() >= 40 {
                    cstr(&v[8..40])
                } else {
                    String::new()
                };
                node.props.push((name, String::new()));
            }
            0x114 => {
                if let Some(last) = node.props.last_mut() {
                    last.1 = cstr(v);
                }
            }
            0x8004 if matches!(node.code, 14 | 19 | 20) => {
                if node.code == 14 {
                    node.pens.push(cstr(v));
                } else if let Some(last) = node.props.last_mut() {
                    last.1 = cstr(v);
                }
            }
            0x8009 if node.code == 16 => node.pens.push(cstr(v)),
            0x1A2 => {
                node.symbol_ref = utf16_runs(v).into_iter().next();
            }
            0x802B..=0x802D
            | 0x3F
            | 0x125
            | 0x140..=0x143
            | 0x123
            | 0x124
            | 0x117
            | 0x1A1
            | 0xE3
            | 0x8009
            | 0x802A => {}
            // trend configuration scalars
            0x42..=0x98 | 0xA7..=0xD2 | 0xE5 | 0xE6 => {}
            t => self.unknown(format!("object{}:{t:04x}", node.code)),
        }
    }

    fn object(&mut self, open: u32) -> Result<Object, FormatError> {
        let close = match open {
            0x2A => 0x2F,
            0x2B => 0x2E,
            _ => 0x30,
        };
        let mut node = Object {
            code: -1,
            ..Default::default()
        };
        let mut typed = false;
        loop {
            let Some(r) = self.peek().cloned() else {
                return bad("object not closed");
            };
            if r.value.is_none() && matches!(r.tag, 0x2A..=0x2C) && typed {
                self.pos += 1;
                let child = self.object(r.tag)?;
                node.children.push(child);
                continue;
            }
            if r.value.is_none() && r.tag == 0x31 {
                self.pos += 1;
                let links = self.links()?;
                match node.children.last_mut() {
                    Some(c) => c.links.extend(links),
                    None => node.links.extend(links),
                }
                continue;
            }
            self.pos += 1;
            if r.value.is_none() {
                if r.tag == close {
                    break;
                }
                if !matches!(
                    r.tag,
                    0x113 | 0x3B | 0x41 | 0x47 | 0x48 | 0xA3 | 0xA5 | 0xE1 | 0x1A0
                ) {
                    self.unknown(format!("block:{:04x}", r.tag));
                }
                continue;
            }
            if r.tag == 0x2D {
                typed = true;
            }
            self.props(&mut node, &r);
        }
        if let Some(r) = self.peek()
            && r.value.is_none()
            && r.tag == 0x31
        {
            self.pos += 1;
            let links = self.links()?;
            node.links.extend(links);
        }
        Ok(node)
    }
}

/// Parse one window file.
pub fn parse(bytes: &[u8]) -> Result<Window, FormatError> {
    let mut rd = Reader {
        recs: records(bytes)?,
        pos: 0,
        unknown: BTreeMap::new(),
    };
    let first = rd.next()?;
    if first.tag != 0x32 || first.value.is_some() {
        return bad("not an InTouch window file (no start marker)");
    }
    let mut hdr: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    loop {
        let r = rd.next()?;
        match r.value {
            None if r.tag == 0x34 => break,
            None => {}
            Some(v) => {
                hdr.insert(r.tag, v);
            }
        }
    }
    let g = |t: u32| hdr.get(&t).and_then(|v| i32_of(v));
    let kind = match g(0x1E) {
        Some(40) => WindowKind::Replace,
        Some(41) => WindowKind::Overlay,
        _ => WindowKind::Popup,
    };

    // Window scripts: 0x00FA, then three slots (0x00FB present flag, 0x8004
    // source); 0x00FF (period, ms) follows slot 2.
    const SLOTS: [&str; 3] = ["on_show", "while_showing", "on_hide"];
    let mut scripts: Vec<WindowScript> = Vec::new();
    let mut slot = 0usize;
    while let Some(r) = rd.peek().cloned() {
        let Some(v) = r.value else { break };
        rd.pos += 1;
        match r.tag {
            0xFA | 0x802B..=0x802D => {}
            0xFB => slot += 1,
            0xFF => {
                if let Some(s) = scripts.last_mut() {
                    s.period_ms = i32_of(&v);
                }
            }
            0x8004 => {
                let source = cstr(&v);
                if !source.trim().is_empty() {
                    scripts.push(WindowScript {
                        when: SLOTS
                            .get(slot.saturating_sub(1))
                            .copied()
                            .unwrap_or("on_show"),
                        source,
                        period_ms: None,
                    });
                }
            }
            t => rd.unknown(format!("window:{t:04x}")),
        }
    }

    let mut objects = Vec::new();
    loop {
        let r = rd.next()?;
        match (r.tag, r.value.is_none()) {
            (0x33, true) => break,
            (0x2A..=0x2C, true) => objects.push(rd.object(r.tag)?),
            (t, _) => rd.unknown(format!("top:{t:04x}")),
        }
    }
    let end = rd.next()?;
    if end.tag != 0 || end.value.is_some() {
        return bad("missing end marker");
    }
    if rd.pos != rd.recs.len() {
        return bad("records after the end marker");
    }
    Ok(Window {
        format: g(0x3C),
        name: hdr.get(&0x13).map(|v| cstr(v)).unwrap_or_default(),
        comment: hdr.get(&0x14).map(|v| cstr(v)).unwrap_or_default(),
        kind,
        x: g(0x1F).unwrap_or(0),
        y: g(0x20).unwrap_or(0),
        width: g(0x21).unwrap_or(0),
        height: g(0x22).unwrap_or(0),
        background: g(0x17),
        title_bar: g(0x15),
        scripts,
        objects,
        unknown: rd.unknown,
    })
}

fn printable_runs(b: &[u8], min: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for &c in b {
        if (0x20..0x7F).contains(&c) {
            cur.push(c as char);
        } else {
            if cur.len() >= min {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
        }
    }
    if cur.len() >= min {
        out.push(cur);
    }
    out
}

fn utf16_runs(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in b.as_chunks::<2>().0 {
        if (0x20..0x7F).contains(&c[0]) && c[1] == 0 {
            cur.push(c[0] as char);
        } else {
            if cur.len() >= 3 {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
        }
    }
    if cur.len() >= 3 {
        out.push(cur);
    }
    out
}

/// The window index `ww_wdws.ndx`: lines of `<number> <name>`.
pub fn parse_index(text: &str) -> BTreeMap<u32, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let (n, name) = l.split_once(char::is_whitespace)?;
            Some((n.parse().ok()?, name.trim().to_string()))
        })
        .collect()
}

/// `win00512.win` → 512.
pub fn window_number(file_name: &str) -> Option<u32> {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_prefix("win")?.strip_suffix(".win")?;
    (!stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()))
        .then(|| stem.parse().ok())
        .flatten()
}
