//! InTouch window conversion (Integrator and Enterprise).
//!
//! Reads an InTouch application's window files (`winNNNNN.win`, the window
//! index `ww_wdws.ndx`) and its DBDump CSV, and writes Voltrus screens in the
//! core's screen format (docs/screen-format.md): parts, popups, click
//! actions, animation bindings, images, plus disabled script stubs that keep
//! the original QuickScript, and a migration report. Tag references resolve
//! the way the core's free tag import names tags (`voltrus import intouch`).
//!
//! Only files are read: no AVEVA software is run. The result goes through the
//! core's project import: a dry run first, then the import.
//!
//! * [`win`]: the window file reader; [`dib`]: embedded bitmaps → PNG.
//! * [`expr`]: expressions and simple scripts → bindings and actions.
//! * [`convert`]: one window → one screen; [`report`]: the migration report.
//! * [`cli`]: `voltrus import intouch-screens`; [`handlers`]: the REST API.

pub mod cli;
pub mod convert;
pub mod dib;
pub mod expr;
pub mod handlers;
pub mod report;
pub mod win;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use voltrus::license::LicenseTier;

use expr::NameMap;
use report::Report;

/// Whether the licence covers the window converter: Integrator or Enterprise.
pub fn licensed(tier: LicenseTier) -> bool {
    tier != LicenseTier::Community
}

pub const LICENCE_MESSAGE: &str = "Converting InTouch windows requires an Integrator or Enterprise licence. The tag import (voltrus import intouch) is free. See https://voltrus.id/voltrus-scada";

/// The files of one InTouch application.
#[derive(Debug, Clone, Default)]
pub struct App {
    /// Window number → `.win` bytes.
    pub windows: BTreeMap<u32, Vec<u8>>,
    /// Window number → name, from `ww_wdws.ndx`.
    pub index: BTreeMap<u32, String>,
    /// `DB.CSV` (DBDump) when the folder holds one.
    pub dbdump: Option<String>,
    pub dde_cfg: Option<String>,
}

/// Largest file read from a folder or a zip, and the most read in total.
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

enum Role {
    Window(u32),
    Index,
    DbDump,
    Dde,
}

fn role(file_name: &str) -> Option<Role> {
    let lower = file_name.to_ascii_lowercase();
    if let Some(n) = win::window_number(&lower) {
        return Some(Role::Window(n));
    }
    match lower.as_str() {
        "ww_wdws.ndx" => Some(Role::Index),
        "db.csv" => Some(Role::DbDump),
        "dde.cfg" => Some(Role::Dde),
        _ => None,
    }
}

impl App {
    fn add(&mut self, role: Role, bytes: Vec<u8>) {
        match role {
            Role::Window(n) => {
                self.windows.insert(n, bytes);
            }
            Role::Index => {
                self.index = win::parse_index(&voltrus::import_intouch::dbdump::decode_text(&bytes))
            }
            Role::DbDump => {
                self.dbdump = Some(voltrus::import_intouch::dbdump::decode_text(&bytes))
            }
            Role::Dde => self.dde_cfg = Some(voltrus::import_intouch::dbdump::decode_text(&bytes)),
        }
    }

    /// An application folder (not recursive).
    pub fn read_dir(dir: &std::path::Path) -> anyhow::Result<App> {
        let mut app = App::default();
        let mut total = 0u64;
        for entry in
            std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?
        {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(role) = role(&name) else { continue };
            let meta = entry.metadata()?;
            if !meta.is_file() || meta.len() > MAX_FILE {
                continue;
            }
            total += meta.len();
            if total > MAX_TOTAL {
                bail!("the application folder is larger than the converter reads (2 GB)");
            }
            app.add(role, std::fs::read(entry.path())?);
        }
        if app.windows.is_empty() {
            bail!("no window files (winNNNNN.win) in {}", dir.display());
        }
        Ok(app)
    }

    /// A zip of an application folder: the folder inside it with the most
    /// window files.
    pub fn read_zip(bytes: &[u8]) -> anyhow::Result<App> {
        let mut zip =
            zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a zip file")?;
        let mut counts: HashMap<String, usize> = HashMap::new();
        for i in 0..zip.len() {
            let f = zip.by_index_raw(i)?;
            let name = f.name()?.replace('\\', "/");
            let (dir, file) = name.rsplit_once('/').unwrap_or(("", name.as_str()));
            if win::window_number(file).is_some() {
                *counts.entry(dir.to_string()).or_insert(0) += 1;
            }
        }
        let Some((dir, _)) = counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        else {
            bail!("no window files (winNNNNN.win) in the zip");
        };
        let mut app = App::default();
        let mut total = 0u64;
        for i in 0..zip.len() {
            let mut f = zip.by_index(i)?;
            let name = f.name()?.replace('\\', "/");
            let (d, file) = name.rsplit_once('/').unwrap_or(("", name.as_str()));
            if d != dir || f.is_dir() {
                continue;
            }
            let Some(role) = role(file) else { continue };
            if f.size() > MAX_FILE {
                continue;
            }
            total += f.size();
            if total > MAX_TOTAL {
                bail!("the zip unpacks to more than the converter reads (2 GB)");
            }
            let mut buf = Vec::with_capacity(f.size() as usize);
            (&mut f).take(MAX_FILE).read_to_end(&mut buf)?;
            app.add(role, buf);
        }
        Ok(app)
    }
}

/// How to convert.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Options {
    /// Put before every screen id (`it_` → `it_main`), so converted screens
    /// cannot replace screens of the same name.
    pub screen_prefix: String,
    /// Draw a marker over parts that lost an animation link or action.
    pub markers: bool,
    /// Also put the tag import (devices, tags) in the project, for a project
    /// that does not have the tags yet.
    pub include_tags: bool,
    /// Only these window numbers (all when empty).
    pub windows: Vec<u32>,
    /// The tag import's own options (device addresses, write access, …).
    pub tags: voltrus::import_intouch::Options,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            screen_prefix: String::new(),
            markers: true,
            include_tags: false,
            windows: Vec::new(),
            tags: voltrus::import_intouch::Options::default(),
        }
    }
}

/// The converted project and its report.
pub struct Conversion {
    /// The `voltrus-project/1` document as JSON (sections `images`,
    /// `scripts`, `screens`, and with `include_tags` the tag import's).
    pub project: Value,
    pub report: Report,
}

impl Conversion {
    pub fn yaml(&self) -> anyhow::Result<String> {
        Ok(serde_yaml_neo::to_string(&self.project)?)
    }

    /// Drop scripts the database already has: a converted stub must not
    /// replace a script someone translated since the last conversion.
    pub fn keep_existing_scripts(&mut self, existing: &HashSet<String>) -> usize {
        let Some(scripts) = self
            .project
            .get_mut("scripts")
            .and_then(Value::as_array_mut)
        else {
            return 0;
        };
        let before = scripts.len();
        scripts.retain(|s| !s["name"].as_str().is_some_and(|n| existing.contains(n)));
        let kept = before - scripts.len();
        if kept > 0 {
            self.report.notes.push(format!(
                "{kept} script(s) already in the project were kept as they are (not replaced by a stub)."
            ));
        }
        kept
    }
}

/// Tag names from a project's `tags` section (`source_config.intouch_tag`).
pub fn names_from_tags(tags: &[Value], names: &mut NameMap) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for t in tags {
        let base = format!(
            "{}/{}",
            t["device"].as_str().unwrap_or_default(),
            t["key"].as_str().unwrap_or_default()
        );
        let n = counts.entry(base.clone()).or_insert(0);
        *n += 1;
        let reference = if *n == 1 { base } else { format!("{base}#{n}") };
        if let Some(name) = t["source_config"]["intouch_tag"].as_str() {
            names.insert_info(expr::TagInfo {
                reference,
                name: name.to_string(),
                comment: t["name"]
                    .as_str()
                    .filter(|c| *c != name)
                    .unwrap_or_default()
                    .to_string(),
                unit: t["unit"].as_str().unwrap_or_default().to_string(),
                min: t["min"].as_f64(),
                max: t["max"].as_f64(),
            });
        }
    }
}

/// Tag names from the database: tags the InTouch tag import made carry
/// their InTouch name.
pub fn names_from_db(c: &rusqlite::Connection) -> anyhow::Result<NameMap> {
    let refs: HashMap<i64, String> = voltrus::project_yaml::export::tag_refs(c)?
        .into_iter()
        .collect();
    let mut stmt = c.prepare(
        "SELECT id, source_config, name, unit, min_val, max_val FROM data_sources WHERE source_config LIKE '%intouch_tag%' ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<f64>>(4)?,
            r.get::<_, Option<f64>>(5)?,
        ))
    })?;
    let mut names = NameMap::default();
    for row in rows {
        let (id, cfg, comment, unit, min, max) = row?;
        let Some(name) = cfg
            .and_then(|c| serde_json::from_str::<Value>(&c).ok())
            .and_then(|v| v["intouch_tag"].as_str().map(str::to_string))
        else {
            continue;
        };
        if let Some(r) = refs.get(&id) {
            names.insert_info(expr::TagInfo {
                reference: r.clone(),
                comment: comment.filter(|c| *c != name).unwrap_or_default(),
                name,
                unit: unit.unwrap_or_default(),
                min,
                max,
            });
        }
    }
    Ok(names)
}

/// Script names already in the database.
pub fn script_names(c: &rusqlite::Connection) -> anyhow::Result<HashSet<String>> {
    let mut stmt = c.prepare("SELECT name FROM scripts")?;
    let names = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    Ok(names)
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').chars().take(60).collect()
}

/// Convert an application. `db_names` are tag names the database already
/// knows (used for names the DBDump does not give).
pub fn convert(app: &App, db_names: Option<NameMap>, opts: &Options) -> anyhow::Result<Conversion> {
    let mut report = Report::default();
    let mut names = NameMap::default();
    let mut tag_project: Option<Value> = None;
    if let Some(dump) = &app.dbdump {
        let tc = voltrus::import_intouch::convert(dump, app.dde_cfg.as_deref(), &opts.tags)
            .context("reading the DBDump")?;
        let doc: Value =
            serde_yaml_neo::from_str(&tc.yaml).context("reading the tag import's project")?;
        if let Some(tags) = doc["tags"].as_array() {
            names_from_tags(tags, &mut names);
        }
        tag_project = Some(doc);
    }
    if let Some(db) = db_names {
        if names.is_empty() {
            names = db;
        } else {
            report.notes.push("Tag names come from the DBDump.".into());
        }
    }
    if names.is_empty() {
        report.notes.push(
            "No tag names: give the application's DBDump (DB.CSV), or import its tags first. Every tag reference is reported unresolved."
                .into(),
        );
    }
    report.totals.tag_names_known = names.len();

    // Parse every window first: navigation needs all of them.
    let wanted: HashSet<u32> = opts.windows.iter().copied().collect();
    let mut parsed: BTreeMap<u32, win::Window> = BTreeMap::new();
    for (n, bytes) in &app.windows {
        if !wanted.is_empty() && !wanted.contains(n) {
            continue;
        }
        match win::parse(bytes) {
            Ok(w) => {
                for (k, v) in &w.unknown {
                    *report.unknown_records.entry(k.clone()).or_insert(0) += v;
                }
                parsed.insert(*n, w);
            }
            Err(e) => report.failed.push((*n, e.to_string())),
        }
    }

    let mut screens: BTreeMap<u32, String> = BTreeMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut by_name: HashMap<String, u32> = HashMap::new();
    for (n, w) in &parsed {
        let name = app
            .index
            .get(n)
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| w.name.clone());
        by_name.entry(name.to_ascii_lowercase()).or_insert(*n);
        by_name.entry(w.name.to_ascii_lowercase()).or_insert(*n);
        let base = match slug(&name) {
            s if s.is_empty() => format!("win{n}"),
            s => s,
        };
        let base = format!("{}{base}", opts.screen_prefix);
        let mut id = base.clone();
        let mut k = 2;
        while used.contains(&id) {
            id = format!("{base}_{k}");
            k += 1;
        }
        used.insert(id.clone());
        screens.insert(*n, id);
    }
    // Windows known by name only (not converted in this run) still resolve
    // for the missing-window check.
    for (n, name) in &app.index {
        by_name.entry(name.to_ascii_lowercase()).or_insert(*n);
    }

    // Main windows' origin: the most common position of replace windows.
    let mut origins: HashMap<(i32, i32), usize> = HashMap::new();
    for w in parsed
        .values()
        .filter(|w| w.kind == win::WindowKind::Replace)
    {
        *origins.entry((w.x, w.y)).or_insert(0) += 1;
    }
    let origin = origins
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|(p, _)| p)
        .unwrap_or((0, 0));
    if origin != (0, 0) {
        report.notes.push(format!(
            "Main windows sit at {}, {} on the InTouch screen; overlays and popups open at their position relative to it.",
            origin.0, origin.1
        ));
    }

    let ctx = convert::Ctx {
        names: &names,
        screens: &screens,
        by_name: &by_name,
        origin,
        markers: opts.markers,
    };
    let mut shared = convert::Shared::default();
    let mut screen_values = Vec::new();
    for (n, w) in &parsed {
        let (screen, wr) = convert::window(w, *n, &screens[n], &ctx, &mut shared);
        screen_values.push(screen);
        report.windows.push(wr);
    }

    use base64::Engine;
    let images: Vec<Value> = shared
        .images
        .iter()
        .map(|(id, png)| {
            json!({
                "id": id,
                "name": format!("intouch-{}.png", &id[..12]),
                "mime": "image/png",
                "data": base64::engine::general_purpose::STANDARD.encode(png),
            })
        })
        .collect();
    report.totals.images = images.len();
    report.totals.image_uses = shared.image_uses;
    report.totals.script_stubs = shared.scripts.len();
    report.totals.actions_from_scripts = shared.actions_from_scripts;
    report.finish();

    let mut project = serde_json::Map::new();
    project.insert("format".into(), json!(voltrus::project_yaml::FORMAT));
    if opts.include_tags
        && let Some(Value::Object(tp)) = tag_project
    {
        for (k, v) in tp {
            if !matches!(
                k.as_str(),
                "format" | "screens" | "server_version" | "generated_at"
            ) {
                project.insert(k, v);
            }
        }
    }
    if !images.is_empty() {
        project.insert("images".into(), Value::Array(images));
    }
    if !shared.scripts.is_empty() {
        project.insert("scripts".into(), Value::Array(shared.scripts));
    }
    project.insert("screens".into(), Value::Array(screen_values));
    Ok(Conversion {
        project: Value::Object(project),
        report,
    })
}
