//! Tests on synthetic window files written here from the format notes; the
//! tags come from the core's synthetic DBDump fixture. Made-up names only.

use std::collections::HashSet;

use serde_json::Value;

use super::*;

/// Writes `.win` records.
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    fn marker(&mut self, tag: u32) -> &mut Self {
        self.0.extend_from_slice(&12u32.to_le_bytes());
        self.0.extend_from_slice(&tag.to_le_bytes());
        self.0.extend_from_slice(&0u32.to_le_bytes());
        self
    }
    fn prop(&mut self, tag: u32, data: &[u8]) -> &mut Self {
        let pad = (4 - data.len() % 4) % 4;
        let len = 20 + data.len() + pad;
        for v in [len as u32, tag, 1, data.len() as u32, tag] {
            self.0.extend_from_slice(&v.to_le_bytes());
        }
        self.0.extend_from_slice(data);
        self.0.extend(std::iter::repeat_n(0, pad));
        self
    }
    fn int(&mut self, tag: u32, v: i32) -> &mut Self {
        self.prop(tag, &v.to_le_bytes())
    }
    fn ints(&mut self, tag: u32, v: &[i32]) -> &mut Self {
        let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        self.prop(tag, &b)
    }
    fn text(&mut self, tag: u32, s: &str) -> &mut Self {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        self.prop(tag, &b)
    }
    fn double(&mut self, tag: u32, v: f64) -> &mut Self {
        self.prop(tag, &v.to_le_bytes())
    }
    fn header(&mut self, name: &str, kind: i32, rect: [i32; 4], bg: i32) -> &mut Self {
        self.marker(0x32)
            .text(0x13, name)
            .int(0x1E, kind)
            .int(0x1F, rect[0])
            .int(0x20, rect[1])
            .int(0x21, rect[2])
            .int(0x22, rect[3])
            .int(0x17, bg)
            .int(0x15, 1)
            .int(0x3C, 2170)
            .marker(0x34)
    }
    fn end(&mut self) -> Vec<u8> {
        self.marker(0x33).marker(0);
        std::mem::take(&mut self.0)
    }
    fn obj(&mut self, code: i32, bbox: [i32; 4]) -> &mut Self {
        self.marker(0x2A).int(0x2D, code).ints(0x37, &bbox)
    }
    fn pen(&mut self, style: i32, width: i32, colour: i32) -> &mut Self {
        self.ints(0x35, &[style, width, 0, colour])
    }
    fn brush(&mut self, style: i32, colour: i32) -> &mut Self {
        self.ints(0x36, &[style, colour, 0])
    }
    fn font(&mut self, face: &str, height: i32, weight: i32) -> &mut Self {
        let mut b = vec![0u8; 60];
        b[0..4].copy_from_slice(&height.to_le_bytes());
        b[16..20].copy_from_slice(&weight.to_le_bytes());
        b[28..28 + face.len()].copy_from_slice(face.as_bytes());
        self.prop(0x23, &b)
    }
    fn close(&mut self) -> &mut Self {
        self.marker(0x2F)
    }
    fn links(&mut self, links: &[&dyn Fn(&mut W)]) -> &mut Self {
        self.marker(0x31);
        for l in links {
            self.marker(0x8001);
            l(self);
            self.marker(0x800E);
        }
        self.marker(0x800F)
    }
}

const RED: i32 = 0x0000FF;
const GREEN: i32 = 0x00FF00;
const GREY: i32 = 0xC0C0C0;

fn dib_2x2() -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&2i32.to_le_bytes());
    d.extend_from_slice(&2i32.to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&24u16.to_le_bytes());
    d.extend_from_slice(&[0; 24]);
    d.extend_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
    d.extend_from_slice(&[0, 255, 0, 255, 255, 255, 0, 0]);
    d
}

/// The main window: every kind of part, link and loss the converter handles.
fn main_window() -> Vec<u8> {
    let mut w = W::default();
    w.header("Feed Overview", 40, [0, 80, 1280, 720], GREY);
    // window script: on show
    w.int(0xFA, 1)
        .int(0xFB, 1)
        .text(0x8004, "AUTO_MODE = 1;\r\nLogMessage(\"shown\");")
        .int(0xFB, 0)
        .int(0xFF, 1000)
        .int(0xFB, 0);

    // 1 rectangle, fill colour by P101_RUN, blink with colours
    w.obj(9, [100, 100, 200, 160])
        .pen(0, 2, 0)
        .brush(0, GREY)
        .close();
    w.links(&[
        &|w| {
            w.int(0x8002, 301)
                .text(0x8004, "P101_RUN")
                .int(0x8005, GREY)
                .int(0x8006, GREEN);
        },
        &|w| {
            w.int(0x8002, 583)
                .text(0x8004, "P101_TRIP")
                .int(0x802E, 0)
                .int(0x802F, 0)
                .int(0x8030, 0)
                .int(0x8031, RED)
                .int(0x8032, 2093);
        },
    ]);
    // 2 text: analog display of PT_301 with ##.# format
    w.obj(13, [210, 100, 300, 120])
        .font("Arial", -14, 700)
        .text(0x25, "##.#")
        .int(0x24, 2)
        .pen(0, 1, 0)
        .close();
    w.links(&[&|w| {
        w.int(0x8002, 611).text(0x8004, "PT_301 * 2");
    }]);
    // 3 button: show window 2, and window 99 that does not exist
    w.marker(0x2A)
        .int(0x2D, 17)
        .ints(0x37, &[10, 10, 110, 40])
        .text(0x25, "Details")
        .close();
    w.links(&[&|w| {
        w.int(0x8002, 403)
            .marker(0xA000)
            .int(0xA001, 2)
            .int(0xA003, 2)
            .int(0xA003, 99);
    }]);
    // 4 button: simple script → write action
    w.obj(17, [120, 10, 220, 40]).text(0x25, "Start").close();
    w.links(&[&|w| {
        w.int(0x8002, 402)
            .int(0x803C, 1)
            .text(0x800D, "P101_RUN = 1;")
            .int(0x803C, 0)
            .int(0x803C, 0);
    }]);
    // 5 button: logic script → disabled stub
    w.obj(17, [230, 10, 330, 40]).text(0x25, "Logic").close();
    w.links(&[&|w| {
        w.int(0x8002, 402)
            .int(0x803C, 1)
            .text(0x800D, "IF AUTO_MODE THEN\r\n  P101_RUN = 0;\r\nENDIF;");
    }]);
    // 6 bitmap
    w.obj(2, [400, 100, 402, 102]);
    let dib = dib_2x2();
    w.prop(0xD0, &(dib.len() as u32).to_le_bytes());
    w.0.extend_from_slice(&dib);
    w.close();
    // 7 cell with a visibility link, holding an ellipse and a line
    w.marker(0x2B)
        .int(0x2D, 12)
        .ints(0x37, &[500, 100, 600, 200]);
    w.obj(3, [500, 100, 560, 160])
        .pen(5, 1, 0)
        .brush(0, RED)
        .close();
    w.marker(0x2A)
        .int(0x2D, 5)
        .ints(0x38, &[500, 180])
        .ints(0x39, &[600, 180])
        .pen(1, 1, 0)
        .close();
    w.marker(0x2E);
    w.links(&[&|w| {
        w.int(0x8002, 581)
            .text(0x8004, "AUTO_MODE")
            .int(0x8007, 1871);
    }]);
    // 8 alarm wizard → placeholder (its drawing is not converted)
    w.marker(0x2C)
        .int(0x2D, 19)
        .text(0x111, "wzalmobj1")
        .ints(0x37, &[10, 300, 610, 500])
        .marker(0x113);
    w.obj(9, [10, 300, 610, 500]).brush(0, GREY).close();
    w.marker(0x30);
    // 9 ArchestrA symbol → placeholder
    let sym: Vec<u8> = "Symbol:Valve_X"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    w.marker(0x2A)
        .int(0x2D, 24)
        .ints(0x37, &[700, 100, 760, 160])
        .prop(0x1A2, &sym)
        .close();
    // 10 polygon with percent fill and an unknown tag (marker)
    w.obj(7, [800, 100, 900, 200])
        .int(0x26, 3)
        .ints(0x27, &[800, 200])
        .ints(0x27, &[850, 100])
        .ints(0x27, &[900, 200])
        .brush(0, GREEN)
        .close();
    w.links(&[
        &|w| {
            w.int(0x8002, 561)
                .text(0x8004, "PT_301")
                .double(0x8017, 0.0)
                .double(0x8018, 10.0)
                .double(0x801E, 0.0)
                .double(0x801F, 100.0)
                .int(0x8020, 1805)
                .int(0x8023, GREY);
        },
        &|w| {
            w.int(0x8002, 581)
                .text(0x8004, "GHOST_TAG > 1")
                .int(0x8007, 1870);
        },
    ]);
    // 11 text with user input and a disable link on $AccessLevel
    w.obj(13, [210, 130, 300, 150]).text(0x25, "#").close();
    w.links(&[
        &|w| {
            w.int(0x8002, 608)
                .text(0x8009, "BATCH_COUNT")
                .text(0x8015, "Batches")
                .text(0x8017, "0")
                .text(0x8018, "999");
        },
        &|w| {
            w.int(0x8002, 585)
                .text(0x8004, "$AccessLevel < 5000")
                .int(0x8039, 0);
        },
    ]);
    // 12 discrete push button: toggle
    w.obj(9, [10, 600, 60, 630]).brush(0, GREY).close();
    w.links(&[&|w| {
        w.int(0x8002, 401)
            .text(0x8009, "AUTO_MODE")
            .int(0x800C, 1852);
    }]);
    // 13 a rectangle in the scratch area, outside the window
    w.obj(9, [5000, 5000, 5100, 5100]).close();
    w.end()
}

fn popup_window() -> Vec<u8> {
    let mut w = W::default();
    w.header("Pump Detail", 42, [300, 280, 400, 300], 0xFFFFFF);
    w.obj(13, [10, 10, 390, 40])
        .font("Tahoma", 16, 400)
        .text(0x25, "Pump")
        .close();
    w.links(&[&|w| {
        w.int(0x8002, 613)
            .text(0x8004, "P101_RUN")
            .text(0x8012, "RUNNING")
            .text(0x8013, "STOPPED");
    }]);
    w.obj(17, [300, 260, 390, 290]).text(0x25, "Close").close();
    w.links(&[&|w| {
        w.int(0x8002, 402).int(0x803C, 1).text(0x800D, "HideSelf;");
    }]);
    w.end()
}

fn app() -> App {
    let mut app = App::default();
    app.windows.insert(1, main_window());
    app.windows.insert(2, popup_window());
    app.index.insert(1, "Feed Overview".into());
    app.index.insert(2, "Pump Detail".into());
    app.dbdump = Some(include_str!("../../../core/tests/fixtures/intouch/DB.CSV").to_string());
    app.dde_cfg = None;
    app
}

fn rows(project: &Value, screen: &str) -> Vec<Value> {
    project["screens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == screen)
        .unwrap_or_else(|| panic!("no screen {screen}"))["scada"]["equipment"]
        .as_array()
        .unwrap()
        .clone()
}

fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
    rows.iter()
        .find(|r| r["equipment_id"] == id)
        .unwrap_or_else(|| {
            panic!(
                "no row {id}: {}",
                serde_json::to_string_pretty(rows).unwrap()
            )
        })
}

#[test]
fn the_window_reader_reads_the_synthetic_window() {
    let w = win::parse(&main_window()).unwrap();
    assert_eq!(w.name, "Feed Overview");
    assert_eq!(w.kind, win::WindowKind::Replace);
    assert_eq!((w.x, w.y, w.width, w.height), (0, 80, 1280, 720));
    assert_eq!(w.format, Some(2170));
    assert_eq!(w.scripts.len(), 1);
    assert_eq!(w.scripts[0].when, "on_show");
    assert_eq!(w.objects.len(), 13);
    assert_eq!(w.objects[6].children.len(), 2);
    assert_eq!(w.objects[6].links[0].code, 581);
    assert!(w.unknown.is_empty(), "{:?}", w.unknown);
    // A truncated file is refused, not guessed.
    let b = main_window();
    assert!(win::parse(&b[..b.len() - 7]).is_err());
    assert!(win::parse(b"garbage!!!!!").is_err());
}

#[test]
fn a_window_converts_into_parts_bindings_and_actions() {
    let c = convert(&app(), None, &Options::default()).unwrap();
    let main = rows(&c.project, "feed_overview");
    let pop = rows(&c.project, "pump_detail");

    // Settings rows: replace at its size; the popup relative to the main origin.
    let s = row(&main, "__screen");
    assert_eq!(s["config"]["kind"], "replace");
    assert_eq!(
        (s["width"].as_i64(), s["height"].as_i64()),
        (Some(1280), Some(720))
    );
    assert_eq!(s["config"]["background"], "#c0c0c0");
    let s = row(&pop, "__screen");
    assert_eq!(s["config"]["kind"], "popup");
    assert_eq!((s["x"].as_i64(), s["y"].as_i64()), (Some(300), Some(200)));

    // Rectangle with a discrete fill colour and blink colours.
    let r = row(&main, "o1");
    assert_eq!(r["equipment_type"], "shape");
    assert_eq!(r["config"]["fill"], "#c0c0c0");
    assert_eq!(r["config"]["strokeWidth"], 2);
    assert_eq!(
        r["config"]["bindings"]["fill"]["expr"],
        "({PLC1/p101_run}) ? \"#00ff00\" : \"#c0c0c0\""
    );
    assert_eq!(r["config"]["bindings"]["blink"]["expr"], "{PLC1/p101_trip}");
    assert_eq!(r["config"]["blinkFill"], "#ff0000");
    assert_eq!(r["config"]["blinkSpeed"], "fast");

    // Value display.
    let t = row(&main, "o2");
    assert_eq!(t["config"]["format"], "%.1f");
    assert_eq!(
        t["config"]["bindings"]["value"]["expr"],
        "{PLC1/pt_301} * 2"
    );
    assert_eq!(t["config"]["fontSize"], 14);
    assert_eq!(t["config"]["fontWeight"], "bold");
    assert_eq!(t["config"]["align"], "right");

    // Buttons: show window by number; a missing target gets a marker.
    let b = row(&main, "o3");
    assert_eq!(b["config"]["actions"][0]["do"], "open");
    assert_eq!(b["config"]["actions"][0]["screen"], "pump_detail");
    row(&main, "o3_face");
    row(&main, "o3_mark");
    let b = row(&main, "o4");
    assert_eq!(b["config"]["actions"][0]["do"], "write");
    assert_eq!(b["config"]["actions"][0]["tag"], "PLC1/p101_run");
    assert_eq!(b["config"]["actions"][0]["value"], 1);
    let b = row(&main, "o5");
    assert_eq!(b["config"]["actions"][0]["do"], "script");
    let script = b["config"]["actions"][0]["script"]
        .as_str()
        .unwrap()
        .to_string();
    let scripts = c.project["scripts"].as_array().unwrap();
    let stub = scripts
        .iter()
        .find(|s| s["name"] == script.as_str())
        .unwrap();
    assert_eq!(stub["enabled"], false);
    assert!(
        stub["source"]
            .as_str()
            .unwrap()
            .contains("//   P101_RUN = 0;")
    );
    assert!(scripts.iter().any(|s| s["name"] == "intouch_w1_on_show"));

    // Bitmap → library image.
    let img = row(&main, "o6");
    let id = img["config"]["image"].as_str().unwrap();
    assert!(
        c.project["images"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == id)
    );

    // Cell → group; its visibility (visible when off) reaches its members.
    let e = row(&main, "o8");
    assert_eq!(e["config"]["shape"], "ellipse");
    assert_eq!(e["config"]["stroke"], "none");
    assert_eq!(
        e["config"]["bindings"]["visible"]["expr"],
        "!({internal/auto_mode})"
    );
    let l = row(&main, "o9");
    assert_eq!(l["config"]["shape"], "line");
    assert_eq!(l["config"]["dash"], "dash");
    assert_eq!(e["config"]["group"], l["config"]["group"]);

    // Placeholders: alarm wizard (its drawing skipped), ArchestrA symbol.
    let p = row(&main, "o10");
    assert_eq!(p["config"]["intouchPlaceholder"], "alarm_wizard");
    row(&main, "o10_label");
    assert_eq!(
        row(&main, "o11")["config"]["intouchPlaceholder"],
        "archestra_symbol"
    );
    assert!(
        row(&main, "o11_label")["config"]["text"]
            .as_str()
            .unwrap()
            .contains("Valve_X")
    );

    // Polygon: points relative to its box, percent fill; unknown tag marked.
    let pg = row(&main, "o12");
    assert_eq!(
        pg["config"]["points"],
        serde_json::json!([[0, 100], [50, 0], [100, 100]])
    );
    assert_eq!(
        pg["config"]["bindings"]["fillPercent"]["expr"],
        "scale({PLC1/pt_301}, 0, 10, 0, 100)"
    );
    assert_eq!(pg["config"]["fillDirection"], "up");
    row(&main, "o12_mark");

    // Number entry; the $AccessLevel disable is reported, not marked.
    let inp = row(&main, "o13");
    assert_eq!(inp["config"]["actions"][0]["do"], "input");
    assert_eq!(inp["config"]["actions"][0]["max"], 999);
    assert!(main.iter().all(|r| r["equipment_id"] != "o13_mark"));

    // Discrete push button: toggle.
    assert_eq!(row(&main, "o14")["config"]["actions"][0]["mode"], "toggle");
    // The scratch-area rectangle is dropped.
    assert!(main.iter().all(|r| r["equipment_id"] != "o15"));

    // Popup: discrete display and close.
    let t = row(&pop, "o1");
    assert_eq!(
        t["config"]["bindings"]["text"]["expr"],
        "({PLC1/p101_run}) ? \"RUNNING\" : \"STOPPED\""
    );
    assert_eq!(t["config"]["fontSize"], 14);
    assert_eq!(row(&pop, "o2")["config"]["actions"][0]["do"], "close");

    // z order is file order.
    let zs: Vec<i64> = main
        .iter()
        .map(|r| r["config"]["z"].as_i64().unwrap())
        .collect();
    assert!(zs.windows(2).all(|p| p[0] < p[1]));

    // Report.
    let r = &c.report;
    assert_eq!(r.totals.windows, 2);
    assert_eq!(r.placeholders_by_reason["alarm_wizard"], 1);
    assert_eq!(r.placeholders_by_reason["archestra_symbol"], 1);
    assert_eq!(r.placeholders_by_reason["missing_window"], 1);
    assert_eq!(r.placeholders_by_reason["unresolved_tag"], 1);
    assert_eq!(r.by_reason["system_tag"], 1);
    assert_eq!(r.by_reason["outside_window"], 1);
    assert_eq!(r.by_reason["script_stub"], 2);
    assert!(
        r.totals.mapped_pct > 80.0 && r.totals.mapped_pct < 100.0,
        "{}",
        r.totals.mapped_pct
    );
    let md = r.to_markdown(true);
    assert!(md.contains("Alarm grid wizard"));
    assert!(md.contains("| 1 | Feed Overview | `feed_overview` | replace |"));
}

#[test]
fn the_project_passes_the_cores_import_checks() {
    let mut opts = Options {
        include_tags: true,
        screen_prefix: "it_".into(),
        ..Default::default()
    };
    opts.tags.keep_write_access = true;
    let c = convert(&app(), None, &opts).unwrap();
    let yaml = c.yaml().unwrap();
    let doc = voltrus::project_yaml::parse_project_yaml(&yaml).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let storage = voltrus::storage::Storage::new_in_memory().unwrap();
    let plan = rt
        .block_on(voltrus::project_yaml::plan_import(
            &storage,
            &doc,
            voltrus::project_yaml::Mode::Merge,
        ))
        .unwrap();
    let text = plan.render();
    assert!(text.contains("it_feed_overview"), "{text}");
    rt.block_on(voltrus::project_yaml::apply_import(
        &storage,
        &doc,
        voltrus::project_yaml::Mode::Merge,
    ))
    .unwrap_or_else(|e| panic!("{e:#}"));
}

#[test]
fn existing_scripts_are_kept_and_names_come_from_the_database() {
    let mut c = convert(&app(), None, &Options::default()).unwrap();
    let mut existing = HashSet::new();
    existing.insert("intouch_w1_on_show".to_string());
    assert_eq!(c.keep_existing_scripts(&existing), 1);
    assert!(
        c.project["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["name"] != "intouch_w1_on_show")
    );

    // Without a DBDump, names the database has (from the tag import) resolve.
    let mut a = app();
    a.dbdump = None;
    let mut names = expr::NameMap::default();
    names.insert("P101_RUN", "PLC1/p101_run".into());
    let c = convert(&a, Some(names), &Options::default()).unwrap();
    let main = rows(&c.project, "feed_overview");
    assert_eq!(
        row(&main, "o4")["config"]["actions"][0]["tag"],
        "PLC1/p101_run"
    );
    assert!(c.report.by_reason["unresolved_tag"] > 1);
}

#[test]
fn an_application_reads_from_a_zip_or_a_folder() {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let o = zip::write::SimpleFileOptions::default();
        z.add_directory("Plant/", o).unwrap();
        z.start_file("Plant/win00001.win", o).unwrap();
        z.write_all(&main_window()).unwrap();
        z.start_file("Plant/WIN00002.WIN", o).unwrap();
        z.write_all(&popup_window()).unwrap();
        z.start_file("Plant/ww_wdws.ndx", o).unwrap();
        z.write_all(b"  1 Feed Overview\r\n  2 Pump Detail\r\n")
            .unwrap();
        z.start_file("Plant/win00001.wbk", o).unwrap();
        z.write_all(b"backup").unwrap();
        z.start_file("Other/notes.txt", o).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }
    let a = App::read_zip(buf.get_ref()).unwrap();
    assert_eq!(a.windows.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(a.index[&2], "Pump Detail");
    assert!(App::read_zip(b"not a zip").is_err());

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("win00007.win"), popup_window()).unwrap();
    std::fs::write(dir.path().join("DB.CSV"), "x").unwrap();
    let a = App::read_dir(dir.path()).unwrap();
    assert!(a.windows.contains_key(&7));
    assert!(a.dbdump.is_some());
    // Only the windows asked for.
    let c = convert(
        &app(),
        None,
        &Options {
            windows: vec![2],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(c.report.totals.windows, 1);
    // Show "Name" of a window not converted in this run still resolves by
    // index name, but has no screen: reported as missing.
    assert_eq!(c.project["screens"].as_array().unwrap().len(), 1);
}

#[test]
fn a_groups_rotation_and_slider_reach_its_members() {
    let mut w = W::default();
    w.header("Fan", 41, [0, 0, 400, 300], GREY);
    w.marker(0x2B)
        .int(0x2D, 12)
        .ints(0x37, &[100, 100, 200, 200]);
    w.obj(9, [100, 100, 150, 200]).brush(0, RED).close();
    w.obj(9, [150, 100, 200, 200]).brush(0, GREEN).close();
    w.marker(0x2E);
    w.links(&[
        &|w| {
            w.int(0x8002, 720)
                .text(0x8004, "PT_301")
                .double(0x8033, 0.0)
                .double(0x8034, 10.0)
                .double(0x8035, 0.0)
                .double(0x8036, 360.0)
                .double(0x8037, 0.0)
                .double(0x8038, 0.0);
        },
        &|w| {
            w.int(0x8002, 511)
                .text(0x8009, "BATCH_COUNT")
                .double(0x8017, 0.0)
                .double(0x8018, 100.0)
                .int(0x801B, 0)
                .int(0x801C, 80);
        },
    ]);
    let mut a = app();
    a.windows = [(5, w.end())].into_iter().collect();
    a.index.clear();
    let c = convert(&a, None, &Options::default()).unwrap();
    let r = rows(&c.project, "fan");
    let left = row(&r, "o2");
    assert_eq!(
        left["config"]["bindings"]["rotateBy"]["expr"],
        "scale({PLC1/pt_301}, 0, 10, 0, 360)"
    );
    assert_eq!(left["config"]["originX"], 1.0);
    assert_eq!(left["config"]["originY"], 0.5);
    assert_eq!(row(&r, "o3")["config"]["originX"], 0.0);
    assert_eq!(
        left["config"]["bindings"]["offsetX"]["expr"],
        "scale({PLC1/batch_count}, 0, 100, 0, 80)"
    );
    let hit = row(&r, "o1_hit");
    assert_eq!(hit["config"]["slider"]["travel"], 80);
    assert!(hit["config"]["bindings"].get("offsetX").is_none());
    assert!(!c.report.by_reason.contains_key("unsupported_link"));
}
