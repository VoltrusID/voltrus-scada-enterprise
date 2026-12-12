//! `voltrus import intouch-screens`: InTouch windows → project file + report.

use std::path::{Path, PathBuf};

use super::{App, Options, convert};

pub const HELP: &str = "\
INTOUCH WINDOWS (Integrator):
    voltrus import intouch-screens <APP_FOLDER|APP.zip> [--dbdump DB.CSV] [--plan]
                                       Convert InTouch windows into screens + a migration report
";

const USAGE: &str = "\
Usage: voltrus import intouch-screens <APP_FOLDER | APP.zip> [OPTIONS]

Convert the windows of an InTouch application (winNNNNN.win, ww_wdws.ndx) into
Voltrus screens and write a project file and a migration report. Nothing is
written to a database: review the report, then run
`voltrus project import <PROJECT> --dry-run` and import it.
Needs an Integrator or Enterprise licence (read from the server's database).

OPTIONS:
    --dbdump <DB.CSV>          The application's DBDump, to resolve tag names
                               (default: DB.CSV in the folder)
    --access <dde.cfg>         Access names for a DBDump without :IOAccess
    -o, --output <PATH>        Project file to write (default: intouch-screens.yaml)
    --report <PATH>            Report to write (default: <output>-report.md; .json for JSON)
    --screen-prefix <P>        Put P before every screen id (e.g. it_)
    --windows <N,N,…>          Only these window numbers
    --with-tags                Also put the devices and tags in the project (a
                               project that has no InTouch tags yet)
    --no-markers               No markers over parts that lost a link
    --plan                     Also print what importing the project would change (dry run)
    --config <PATH>            Server config (licence, --plan; default: config.yaml)
";

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("Error: {msg}");
    eprintln!();
    eprint!("{USAGE}");
    std::process::exit(1);
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("Error: {msg}");
    std::process::exit(1);
}

/// Handles `import intouch-screens …`; false for anything else.
pub async fn handle(args: &[String]) -> bool {
    if args.get(1).map(String::as_str) != Some("import")
        || args.get(2).map(String::as_str) != Some("intouch-screens")
    {
        return false;
    }
    run(&args[3..]).await;
    true
}

async fn run(args: &[String]) {
    let mut input: Option<String> = None;
    let mut dbdump: Option<String> = None;
    let mut access: Option<String> = None;
    let mut output = PathBuf::from("intouch-screens.yaml");
    let mut report_path: Option<PathBuf> = None;
    let mut opts = Options::default();
    let mut plan = false;
    let mut config_path = "config.yaml".to_string();
    let mut i = 0;
    let value = |i: usize, flag: &str| -> String {
        args.get(i + 1)
            .cloned()
            .unwrap_or_else(|| fail(format!("{flag} needs a value")))
    };
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--help" | "-h" => {
                print!("{USAGE}");
                return;
            }
            "--dbdump" => {
                dbdump = Some(value(i, flag));
                i += 1;
            }
            "--access" => {
                access = Some(value(i, flag));
                i += 1;
            }
            "-o" | "--output" => {
                output = PathBuf::from(value(i, flag));
                i += 1;
            }
            "--report" => {
                report_path = Some(PathBuf::from(value(i, flag)));
                i += 1;
            }
            "--screen-prefix" => {
                opts.screen_prefix = value(i, flag);
                i += 1;
            }
            "--windows" => {
                let v = value(i, flag);
                opts.windows = v
                    .split(',')
                    .map(|s| {
                        s.trim().parse().unwrap_or_else(|_| {
                            fail(format!("--windows {v}: not a list of numbers"))
                        })
                    })
                    .collect();
                i += 1;
            }
            "--with-tags" => opts.include_tags = true,
            "--no-markers" => opts.markers = false,
            "--plan" => plan = true,
            "--config" => {
                config_path = value(i, flag);
                i += 1;
            }
            f if f.starts_with('-') => fail(format!("unknown option {f}")),
            f if input.is_none() => input = Some(f.to_string()),
            f => fail(format!("unexpected argument {f}")),
        }
        i += 1;
    }
    let Some(input) = input else {
        fail("the application folder or zip is missing")
    };

    let storage = open_storage(&config_path);
    let tier = crate::licensing::resolve_license_status(&storage)
        .await
        .tier();
    if !super::licensed(tier) {
        die(super::LICENCE_MESSAGE);
    }

    let path = Path::new(&input);
    let mut app = if path.is_dir() {
        App::read_dir(path)
    } else {
        std::fs::read(path)
            .map_err(anyhow::Error::from)
            .and_then(|b| App::read_zip(&b))
    }
    .unwrap_or_else(|e| die(format!("{input}: {e:#}")));
    let read = |p: &str| match std::fs::read(p) {
        Ok(b) => voltrus::import_intouch::dbdump::decode_text(&b),
        Err(e) => die(format!("cannot read {p}: {e}")),
    };
    if let Some(p) = &dbdump {
        app.dbdump = Some(read(p));
    }
    if let Some(p) = &access {
        app.dde_cfg = Some(read(p));
    }
    let db_names = storage.with_conn(|c| super::names_from_db(c)).await.ok();
    let conversion = convert(&app, db_names, &opts).unwrap_or_else(|e| die(format!("{e:#}")));

    let yaml = conversion.yaml().unwrap_or_else(|e| die(format!("{e:#}")));
    if let Err(e) = std::fs::write(&output, &yaml) {
        die(format!("cannot write {}: {e}", output.display()));
    }
    let report_path = report_path.unwrap_or_else(|| {
        let stem = output
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "intouch-screens".into());
        output.with_file_name(format!("{stem}-report.md"))
    });
    let text = if report_path.extension().is_some_and(|e| e == "json") {
        serde_json::to_string_pretty(&conversion.report.to_json()).unwrap_or_default()
    } else {
        conversion.report.to_markdown(true)
    };
    if let Err(e) = std::fs::write(&report_path, text) {
        die(format!("cannot write {}: {e}", report_path.display()));
    }

    let r = &conversion.report;
    let t = &r.totals;
    println!(
        "Read {}: {} window file(s), {} tag name(s) known",
        input,
        app.windows.len(),
        t.tag_names_known
    );
    println!(
        "Screens: {} ({} could not be read); objects {}: {} mapped ({} %), {} with every animation ({} %), {} placeholder(s)",
        t.windows,
        t.windows_failed,
        t.objects,
        t.converted + t.partial,
        t.mapped_pct,
        t.converted,
        t.fully_converted_pct,
        t.placeholders
    );
    println!(
        "Images: {} unique; script stubs: {}; actions from simple scripts: {}",
        t.images, t.script_stubs, t.actions_from_scripts
    );
    if !r.by_reason.is_empty() {
        println!("Losses by reason:");
        let mut rows: Vec<_> = r.by_reason.iter().collect();
        rows.sort_by(|a, b| b.1.cmp(a.1));
        for (k, n) in rows {
            println!("  {n:>7}  {}", super::report::reason_text(k));
        }
    }
    println!("Wrote {} and {}", output.display(), report_path.display());

    if plan {
        let doc = voltrus::project_yaml::parse_project_yaml(&yaml)
            .unwrap_or_else(|e| die(format!("{e:#}")));
        match voltrus::project_yaml::plan_import(&storage, &doc, voltrus::project_yaml::Mode::Merge)
            .await
        {
            Ok(p) => {
                print!("{}", p.render());
                println!("Dry run: nothing was written.");
            }
            Err(e) => die(format!("plan failed: {e:#}")),
        }
    }
    println!(
        "Next: voltrus project import {} --dry-run, then without --dry-run",
        output.display()
    );
}

fn open_storage(config_path: &str) -> voltrus::storage::Storage {
    let app_config = voltrus::config::load_config(config_path)
        .unwrap_or_else(|e| die(format!("config {config_path}: {e}")));
    voltrus::storage::Storage::new_with_key(
        &app_config.db_path,
        app_config.db_encryption_key.as_deref(),
    )
    .unwrap_or_else(|e| die(format!("database: {e}")))
}
