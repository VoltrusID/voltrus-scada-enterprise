# Upgrade notes (Enterprise)

Changes in behaviour of the Enterprise add-on that can need action when
upgrading. Core changes are in `core/docs/upgrade-notes.md`. Newest first.

## v0.63.1

Health-based switchover of hot standby pairs (new in 0.62.0,
[hot-standby.md](enterprise/hot-standby.md#health-based-switchover)):

* **New installs:** on by default, as in 0.62.0.
* **Pairs upgraded from an older release:** stays off. The pair keeps
  liveness-only failover (the standby takes over only when the primary is
  silent) until you turn it on. To turn it on, add to `config.yaml` on both
  nodes and restart them one at a time, standby first:

  ```yaml
  ha:
    health:
      enabled: true
  ```

  Containers can set `VOLTRUS_HA_HEALTH=1` instead. Check
  `GET /api/v1/ha/status`: `health.enabled` is `true` on both nodes and each
  shows the other's score under `health.peer`.
* A pair upgraded to 0.62.0 or 0.63.0 already ran with it on; upgrading such a
  pair to 0.63.1 turns it off unless `ha.health.enabled: true` is set.
