# InTouch window conversion

Converts the windows of an AVEVA (Wonderware) InTouch application into Voltrus
screens and writes a migration report. Licence: Integrator or Enterprise. The
InTouch **tag** import (`voltrus import intouch`, core
`docs/import-intouch.md`) stays free. Code: `enterprise/src/intouch_screens/`,
web client `enterprise/client/src/panels/InTouchScreensPanel.tsx` (tab
**Data › InTouch windows**). Target format: core `docs/screen-format.md`.

Only files are read: the window files WindowMaker saves (`winNNNNN.win`), the
window index (`ww_wdws.ndx`) and the DBDump CSV. No AVEVA software is needed
or run. The reader was written from the file format alone (a stream of
tagged records with Windows `LOGPEN`/`LOGBRUSH`/`LOGFONT` structures and
bitmaps) and refuses a file it cannot read whole instead of guessing.

## Use

Web: **Data › InTouch windows** (admin). Upload a zip of the application
folder; optionally the DBDump. **Preview** converts and shows the report and
the import plan without writing anything; **Import** imports the same
conversion. Screens land as drafts: review them in the Designer, then publish.

CLI (reads the licence from the server's database, `--config`):

```
voltrus import intouch-screens <APP_FOLDER | APP.zip> [--dbdump DB.CSV] [--plan]
voltrus project import intouch-screens.yaml --dry-run
voltrus project import intouch-screens.yaml
```

| Option | Meaning |
|---|---|
| `--dbdump`, `--access` | DBDump CSV and `dde.cfg` (default: `DB.CSV`, `dde.cfg` in the folder) |
| `-o`, `--report` | project file (`intouch-screens.yaml`) and report (`…-report.md`, or `.json`) |
| `--screen-prefix P` | put `P` before every screen id, so converted screens cannot replace others |
| `--windows 1,5,7` | only these window numbers |
| `--with-tags` | also put the devices and tags of the tag import in the project (a project without them) |
| `--no-markers` | no markers over parts that lost a link |
| `--plan` | print the import plan (dry run) |

REST: `POST /api/v1/import/intouch-screens` (admin), multipart `app` (zip),
optional `dbdump`, `dde_cfg`, `options` (JSON: `screen_prefix`, `markers`,
`include_tags`, `windows`, `tags` = the tag import's options), `apply`
(`true` imports) and `include_yaml`. Answers `{applied, report,
report_markdown, plan, project_yaml?}`. An import takes a rollback snapshot
and is audit-logged like any project import.

## Tag names

References resolve the way the tag import names tags, so converted screens bind
to the tags `voltrus import intouch` made: from the DBDump given (or in the
zip), else from tags already in the project that carry their InTouch name
(`source_config.intouch_tag`). Tag fields the DBDump holds become constants
(`.EngUnits`, `.Name`, `.Comment`, `.MinEU`, `.MaxEU`); `Tag.05` reads bit 5;
`?d:Name` wizard references resolve when `Name` is a tag.

## What converts

| InTouch | Voltrus |
|---|---|
| window: replace / overlay / popup, size, background | screen settings row (`__screen`): kind, design size, background; overlays and popups open at their InTouch position relative to the main windows' origin |
| rectangle, rounded rectangle, ellipse, line, polyline, polygon | `shape` with stroke, width, dash, fill |
| text | `text` with font family, size, weight, italic, alignment, colour |
| button | a face (`shape`) and a label (`text`) that takes the clicks |
| bitmap | `image` in the image library (PNG, stored once per picture) |
| cell, symbol, Symbol Factory / SmartSymbol / frame wizards | a flat group of their drawing; the group's visibility, colours, blink, location, rotation and slider reach every member; its touch links go on a clear rectangle over it |
| file order | z order |
| line / fill / text colour (discrete) | binding `(expr) ? on : off` |
| line / fill colour (analog) | `map` binding with the four breakpoints |
| visibility, blink (speed, colours), disable | `visible`, `blink`/`blinkSpeed`/`blink*`, `disabled` |
| percent fill, location, size, orientation | `fillPercent` (+ direction, unfilled colour), `offsetX/Y`, `scaleX/Y` (+ origin), `rotateBy` |
| value display analog / string / discrete | `value` + `format` from the text (`##.#` → `%.1f`); discrete as on/off text |
| discrete push button | write action: direct → momentary, toggle, set, reset |
| show / hide window | `open` / `close` by window number |
| analog user input | `input` with the limits and prompt |
| discrete user input | write `toggle` with confirmation |
| slider | `config.slider` |
| action script of only `Tag = constant`, `Tag = NOT Tag`, `Show "…"`, `Hide "…"`, `HideSelf` | the matching actions |
| any other button or window script | a **disabled** script stub named `intouch_w<window>_…` holding the QuickScript as comments; the button runs it once someone translates and enables it |

## Placeholders and the report

What has no Voltrus twin is drawn as a dashed, labelled **placeholder** over its
area: alarm grid wizards, trends, ActiveX and Windows controls, ArchestrA
symbols, bitmaps that cannot be decoded. A part that lost a link (tag not in
the tag list, system tag, tag field, wizard reference, function without a
twin, a window that does not exist, text entry) keeps its drawing and gets a
small orange **marker** naming what is missing (off with `--no-markers`).
Access-level disables (`$AccessLevel`) are reported, not marked: Voltrus roles
decide who may operate.

The report (Markdown and JSON) has totals (windows, objects, % mapped, %
with every animation, placeholders, images, stubs), losses by reason, and
per window every loss with the part id. Existing scripts are never replaced
by stubs: a stub whose name exists is left out (noted in the report).

## Limits

* The window's own runtime behaviour beyond its links (alarm grid filters,
  trend pens and spans, Windows controls) is listed, not rebuilt.
* InTouch shows several windows side by side (a menu overlay over a main
  window); Voltrus has one main screen with overlays and popups over it, so
  side-by-side layouts need a look.
* QuickScript is not translated beyond the simple statements above.
* Field meanings that rest on file-format analysis rather than a reference
  (analog colour breakpoints, fill direction, slider reference point) are
  marked medium confidence in the code; check them on the converted screen.
