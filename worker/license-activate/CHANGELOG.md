# voltrus-license-activate changelog

Versions of the Worker deployed as `voltrus-license-activate` (activate.voltrus.id, dl-voltrus-scada.voltrus.id).
The version is `package.json` `version`; it is separate from the Voltrus SCADA Enterprise release line.

## 1.1.0 (not deployed yet)

What's new for customers:
- The day-3 and day-10 emails after a purchase now point to the Voltrus Explorers page
  (https://voltrus.id/explorers/) instead of the retired MacTools suite, and describe it as the
  site does: one desktop app per industrial protocol. The "bundles are on the way" promise is gone.
- PasteHere buyers no longer get a link to the retired Sqltui; they get the default (Voltrus Explorers) suggestion (#22).
- Licence keys can be bound to an installation instead of the hardware (`POST /admin/binding`, #29).
  Needs D1 migration `0002_installation_binding.sql` on `voltrus-licenses` before deploying.

## 1.0.0 (deployed 2026-12-06, version 24ed5877)

- Perpetual fallback licence for the SCADA add-on (v0.55.0), per-site licences and support.
