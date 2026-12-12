//! The migration report: per window what converted, what became a
//! placeholder and why, plus totals. JSON for tools, Markdown for people.

use std::collections::BTreeMap;

use serde::Serialize;

/// Reasons, with the text the Markdown report shows.
pub const REASONS: &[(&str, &str)] = &[
    (
        "alarm_wizard",
        "Alarm grid wizard (placeholder: use an alarm list widget)",
    ),
    (
        "trend",
        "Trend or trend wizard (placeholder: use a trend widget)",
    ),
    ("activex", "ActiveX / OCX control (placeholder)"),
    (
        "windows_control",
        "Windows control: list, combo or edit box (placeholder)",
    ),
    (
        "archestra_symbol",
        "ArchestrA symbol (placeholder; its definition is in the Galaxy)",
    ),
    (
        "unknown_object",
        "Object type the converter does not know (placeholder)",
    ),
    ("bitmap", "Bitmap that could not be decoded (placeholder)"),
    ("unresolved_tag", "Tag not in the imported tag list"),
    ("system_tag", "InTouch system tag ($AccessLevel, $Hour, …)"),
    ("typed_reference", "Typed ?d:/?i: reference from a wizard"),
    ("dot_field", "Tag field (.Alarm, .Name, …)"),
    ("function", "Function with no Voltrus twin"),
    ("operator", "Bitwise or shift operator"),
    ("syntax", "Expression the converter could not read"),
    (
        "missing_window",
        "Show/Hide of a window that does not exist",
    ),
    (
        "script_stub",
        "Script kept as a disabled stub (translate by hand)",
    ),
    (
        "text_input",
        "Text entry (tags hold numbers; use a script with a prompt)",
    ),
    (
        "reverse_button",
        "Reverse push button (written as reset on click)",
    ),
    (
        "unsupported_link",
        "Animation link the converter does not map",
    ),
    (
        "outside_window",
        "Object outside the window (WindowMaker scratch area), dropped",
    ),
    ("degenerate", "Shape with too few points, dropped"),
];

pub fn reason_text(key: &str) -> &str {
    REASONS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, t)| *t)
        .unwrap_or(key)
}

/// One loss: what, where and why.
#[derive(Debug, Clone, Serialize)]
pub struct Loss {
    /// Row id on the converted screen (`o12`), or `window` for window scripts.
    pub object: String,
    /// InTouch object or link kind (`text`, `fill colour`, …).
    pub what: String,
    pub reason: &'static str,
    pub detail: String,
    /// Shown on the screen as a placeholder or marker.
    pub visible: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WindowReport {
    pub number: u32,
    pub name: String,
    pub screen: String,
    pub kind: String,
    pub format: Option<i32>,
    pub width: i32,
    pub height: i32,
    /// Drawable objects (groups not counted).
    pub objects: usize,
    /// Drawn as designed with all their animation.
    pub converted: usize,
    /// Drawn, with one or more animation links or actions lost.
    pub partial: usize,
    /// Drawn as a labelled placeholder.
    pub placeholders: usize,
    pub dropped: usize,
    pub scripts: usize,
    pub losses: Vec<Loss>,
}

impl WindowReport {
    pub fn mapped_pct(&self) -> f64 {
        pct(self.converted + self.partial, self.objects)
    }
}

pub fn pct(a: usize, b: usize) -> f64 {
    if b == 0 {
        100.0
    } else {
        (1000.0 * a as f64 / b as f64).round() / 10.0
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub windows: usize,
    pub windows_failed: usize,
    pub objects: usize,
    pub converted: usize,
    pub partial: usize,
    pub placeholders: usize,
    pub dropped: usize,
    pub mapped_pct: f64,
    pub fully_converted_pct: f64,
    pub images: usize,
    pub image_uses: usize,
    pub script_stubs: usize,
    pub actions_from_scripts: usize,
    pub tag_names_known: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub totals: Totals,
    /// Losses by reason (all windows).
    pub by_reason: BTreeMap<String, usize>,
    /// Placeholders and markers by reason.
    pub placeholders_by_reason: BTreeMap<String, usize>,
    pub formats: BTreeMap<String, usize>,
    pub window_kinds: BTreeMap<String, usize>,
    /// Windows that could not be read: (number, error).
    pub failed: Vec<(u32, String)>,
    /// Record tags the reader skipped (format drift check).
    pub unknown_records: BTreeMap<String, usize>,
    pub notes: Vec<String>,
    pub windows: Vec<WindowReport>,
}

impl Report {
    pub fn finish(&mut self) {
        let t = &mut self.totals;
        t.windows = self.windows.len();
        t.windows_failed = self.failed.len();
        t.objects = self.windows.iter().map(|w| w.objects).sum();
        t.converted = self.windows.iter().map(|w| w.converted).sum();
        t.partial = self.windows.iter().map(|w| w.partial).sum();
        t.placeholders = self.windows.iter().map(|w| w.placeholders).sum();
        t.dropped = self.windows.iter().map(|w| w.dropped).sum();
        t.mapped_pct = pct(t.converted + t.partial, t.objects);
        t.fully_converted_pct = pct(t.converted, t.objects);
        self.by_reason.clear();
        self.placeholders_by_reason.clear();
        for w in &self.windows {
            *self.window_kinds.entry(w.kind.clone()).or_insert(0) += 1;
            if let Some(f) = w.format {
                *self.formats.entry(f.to_string()).or_insert(0) += 1;
            }
            for l in &w.losses {
                *self.by_reason.entry(l.reason.to_string()).or_insert(0) += 1;
                if l.visible {
                    *self
                        .placeholders_by_reason
                        .entry(l.reason.to_string())
                        .or_insert(0) += 1;
                }
            }
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// The report for people. With `per_window`, a section per window that
    /// lost something.
    pub fn to_markdown(&self, per_window: bool) -> String {
        let t = &self.totals;
        let mut s = String::from("# InTouch window conversion report\n\n");
        s.push_str(&format!(
            "| | |\n|---|---:|\n| Windows converted | {} |\n| Windows that could not be read | {} |\n| Objects | {} |\n| Mapped (drawn as designed) | {} ({} %) |\n| … of which with every animation | {} ({} %) |\n| Placeholders | {} |\n| Dropped (outside the window, degenerate) | {} |\n| Images (unique / uses) | {} / {} |\n| Script stubs (disabled, translate by hand) | {} |\n| Click actions made from simple scripts | {} |\n| Tag names known from the tag import | {} |\n\n",
            t.windows,
            t.windows_failed,
            t.objects,
            t.converted + t.partial,
            t.mapped_pct,
            t.converted,
            t.fully_converted_pct,
            t.placeholders,
            t.dropped,
            t.images,
            t.image_uses,
            t.script_stubs,
            t.actions_from_scripts,
            t.tag_names_known,
        ));
        if !self.notes.is_empty() {
            s.push_str("## Notes\n\n");
            for n in &self.notes {
                s.push_str(&format!("* {n}\n"));
            }
            s.push('\n');
        }
        if !self.by_reason.is_empty() {
            s.push_str(
                "## Losses by reason\n\n| Reason | All | Shown on screen |\n|---|---:|---:|\n",
            );
            let mut rows: Vec<_> = self.by_reason.iter().collect();
            rows.sort_by(|a, b| b.1.cmp(a.1));
            for (k, n) in rows {
                s.push_str(&format!(
                    "| {} | {n} | {} |\n",
                    reason_text(k),
                    self.placeholders_by_reason.get(k).copied().unwrap_or(0)
                ));
            }
            s.push('\n');
        }
        if !self.failed.is_empty() {
            s.push_str("## Windows that could not be read\n\n");
            for (n, e) in &self.failed {
                s.push_str(&format!("* window {n}: {e}\n"));
            }
            s.push('\n');
        }
        s.push_str("## Windows\n\n| # | Window | Screen | Kind | Size | Objects | Mapped % | Placeholders | Losses |\n|---:|---|---|---|---|---:|---:|---:|---:|\n");
        for w in &self.windows {
            s.push_str(&format!(
                "| {} | {} | `{}` | {} | {}×{} | {} | {} | {} | {} |\n",
                w.number,
                md(&w.name),
                w.screen,
                w.kind,
                w.width,
                w.height,
                w.objects,
                w.mapped_pct(),
                w.placeholders,
                w.losses.len()
            ));
        }
        if per_window {
            for w in self.windows.iter().filter(|w| !w.losses.is_empty()) {
                s.push_str(&format!(
                    "\n### {} {} (`{}`)\n\n",
                    w.number,
                    md(&w.name),
                    w.screen
                ));
                s.push_str("| Part | What | Reason | Detail |\n|---|---|---|---|\n");
                for l in &w.losses {
                    s.push_str(&format!(
                        "| {}{} | {} | {} | {} |\n",
                        l.object,
                        if l.visible { " ◆" } else { "" },
                        md(&l.what),
                        reason_text(l.reason),
                        md(&truncate(&l.detail, 160))
                    ));
                }
            }
            s.push_str("\n◆ shown on the screen as a placeholder or marker.\n");
        }
        s
    }
}

fn md(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}
