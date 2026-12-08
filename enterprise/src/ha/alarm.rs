//! The system alarm for a lost witness (grid review H3).
//!
//! With an arbiter, the active node holds a lease it renews every heartbeat; an
//! arbiter that stays away longer than the lease stops control (the node fences
//! itself and the standby may not take over). The alarm tells the operator the
//! moment a renewal fails, before or as the lease runs out. A `tcp` or `http`
//! witness that stops answering raises it too: the node then loses its guard
//! against an isolated node.
//!
//! It goes through the core alarm table like the core's own system alarms (the
//! security alarm): one alarm per source key, type `event`, broadcast on the
//! WebSocket and sent through the notification rules of the key. Raised and
//! cleared only by the node that consults the witness (the active or fenced
//! node); the row replicates to the standby with the rest of the table.

use anyhow::Result;
use voltrus::notification::email::EmailNotifier;
use voltrus::storage::Storage;
use voltrus::ws_manager::WsManager;

/// Source key of the alarm in the alarm table and the notification rules.
pub const WITNESS_ALARM_KEY: &str = "ha:witness";
const SEVERITY: &str = "critical";

/// The alarm text.
pub fn message(node_id: &str, kind: &str, detail: Option<&str>) -> String {
    let consequence = if kind == "arbiter" {
        "control stops when the lease runs out, and the standby cannot take over until the arbiter is back"
    } else {
        "an isolated node is no longer stopped by the witness check"
    };
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => {
            format!("Hot standby: node {node_id} lost its {kind} witness ({d}); {consequence}")
        }
        None => format!("Hot standby: node {node_id} lost its {kind} witness; {consequence}"),
    }
}

/// Raise the alarm unless one is already open. `Ok(true)` when it was raised now.
pub async fn raise(
    storage: &Storage,
    ws: Option<&WsManager>,
    email: Option<&EmailNotifier>,
    message: &str,
) -> Result<bool> {
    // `Storage::has_any_unresolved_alarm` counts limit alarms (high, low) only.
    let open: i64 = storage
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM alarms WHERE source_key = ?1 AND resolved_at IS NULL",
                [WITNESS_ALARM_KEY],
                |r| r.get(0),
            )?)
        })
        .await?;
    if open > 0 {
        return Ok(false);
    }
    let id = storage
        .create_alarm_with_type(WITNESS_ALARM_KEY, SEVERITY, 0.0, 0.0, message, 0.0, "event")
        .await?;
    let now = voltrus::timeutil::now_secs();
    if let Some(ws) = ws {
        ws.broadcast_alarm(voltrus::ws_types::ServerMessage::Alarm {
            alarm_id: id,
            tag_id: WITNESS_ALARM_KEY.to_string(),
            severity: SEVERITY.into(),
            message: message.to_string(),
            value: 0.0,
            ts: now,
        });
    }
    let alarm = voltrus::models::Alarm {
        id,
        source_key: WITNESS_ALARM_KEY.to_string(),
        source_name: "Hot standby".into(),
        severity: SEVERITY.into(),
        priority: SEVERITY.into(),
        value: 0.0,
        threshold: 0.0,
        message: message.to_string(),
        triggered_at: now,
        resolved_at: None,
        acknowledged_at: None,
        acknowledged_by: None,
        cooldown_until: None,
        shelved_until: None,
        shelved_by: None,
        shelved_reason: None,
        deadband: 0.0,
        state: "active".into(),
        alarm_type: "event".into(),
    };
    let storage = storage.clone();
    let email = email.cloned();
    // Delivery (email, webhook, chat) must not hold up the HA monitor.
    tokio::spawn(async move {
        voltrus::notification::dispatch_alarm_notifications(storage, &alarm, email).await;
    });
    Ok(true)
}

/// Clear the open alarm, if any. `Ok(true)` when one was cleared.
pub async fn clear(storage: &Storage, ws: Option<&WsManager>) -> Result<bool> {
    let changes = storage
        .resolve_active_alarms(WITNESS_ALARM_KEY, None)
        .await?;
    if let Some(ws) = ws
        && !changes.is_empty()
    {
        ws.broadcast_alarm_updates("resolved", None, &changes);
    }
    Ok(!changes.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn open(storage: &Storage) -> Vec<voltrus::models::Alarm> {
        storage
            .list_alarms(None, 100)
            .await
            .unwrap()
            .into_iter()
            .filter(|a| a.source_key == WITNESS_ALARM_KEY && a.resolved_at.is_none())
            .collect()
    }

    #[tokio::test]
    async fn raised_once_cleared_on_recovery_and_raised_again_on_the_next_loss() {
        let storage = Storage::new_in_memory().unwrap();
        let msg = message("node-a", "arbiter", Some("connection refused"));
        assert!(raise(&storage, None, None, &msg).await.unwrap());
        assert!(
            !raise(&storage, None, None, &msg).await.unwrap(),
            "a second loss report while the alarm is open adds nothing"
        );
        let alarms = open(&storage).await;
        assert_eq!(alarms.len(), 1);
        assert_eq!(alarms[0].severity, "critical");
        assert_eq!(alarms[0].alarm_type, "event");
        assert!(alarms[0].message.contains("node-a"));
        assert!(alarms[0].message.contains("connection refused"));

        assert!(clear(&storage, None).await.unwrap());
        assert!(open(&storage).await.is_empty());
        assert!(
            !clear(&storage, None).await.unwrap(),
            "nothing left to clear"
        );

        assert!(raise(&storage, None, None, &msg).await.unwrap());
        assert_eq!(open(&storage).await.len(), 1);
    }

    #[test]
    fn the_message_says_what_the_loss_costs() {
        assert!(message("a", "arbiter", None).contains("control stops"));
        assert!(message("a", "tcp", Some(" ")).ends_with("witness check"));
    }
}
