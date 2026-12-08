//! Kubernetes pod label for the active node of a pair (Helm chart `mode: pair`).
//!
//! With `VOLTRUS_HA_LABEL_POD=1` each node patches its own pod's
//! `voltrus.io/role` label to `active` or `standby` whenever its role changes,
//! through the in-cluster API with the pod's service account (RBAC: `patch` on
//! `pods` in its own namespace only). The chart's `voltrus` Service selects
//! `voltrus.io/role=active`, so operators always reach the node that acts.
//! Patroni labels PostgreSQL pods the same way.
//!
//! Off by default: outside Kubernetes nothing changes. A failed patch is logged
//! and retried at the next role change; it never affects the role itself.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};

pub const LABEL: &str = "voltrus.io/role";
const SA_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

/// Where to patch: from the environment (`POD_NAME`, `POD_NAMESPACE` through the
/// downward API) and the service account files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub api: String,
    pub namespace: String,
    pub pod: String,
    /// The partner's pod (`HA_PEER_POD`, set by the image's entrypoint). A node
    /// that takes over labels it standby too: a frozen or partitioned former
    /// active node cannot remove its own `active` label, and the Service would
    /// keep sending operators to it until Kubernetes declares its node dead.
    pub peer: Option<String>,
}

/// `None` unless `VOLTRUS_HA_LABEL_POD` is `1`/`true` and the pod identity is known.
pub fn target_from_env(get: impl Fn(&str) -> Option<String>) -> Option<Target> {
    let on = get("VOLTRUS_HA_LABEL_POD")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false);
    if !on {
        return None;
    }
    let pod = get("POD_NAME").or_else(|| get("HOSTNAME"))?;
    let namespace = get("POD_NAMESPACE")
        .or_else(|| std::fs::read_to_string(format!("{SA_DIR}/namespace")).ok())?
        .trim()
        .to_string();
    let host = get("KUBERNETES_SERVICE_HOST")?;
    let port = get("KUBERNETES_SERVICE_PORT").unwrap_or_else(|| "443".into());
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let peer = get("HA_PEER_POD").filter(|p| !p.is_empty() && *p != pod);
    Some(Target {
        api: format!("https://{host}:{port}"),
        namespace,
        pod,
        peer,
    })
}

/// The JSON merge patch that sets the role label.
pub fn patch_body(active: bool) -> serde_json::Value {
    serde_json::json!({
        "metadata": { "labels": { LABEL: if active { "active" } else { "standby" } } }
    })
}

async fn patch(target: &Target, pod: &str, active: bool) -> Result<()> {
    let token = std::fs::read_to_string(format!("{SA_DIR}/token"))
        .context("no service account token (automountServiceAccountToken off?)")?;
    let ca = std::fs::read(format!("{SA_DIR}/ca.crt")).context("no service account CA")?;
    let client = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
        .timeout(Duration::from_secs(5))
        .build()?;
    let url = format!(
        "{}/api/v1/namespaces/{}/pods/{}",
        target.api, target.namespace, pod
    );
    let resp = client
        .patch(url)
        .bearer_auth(token.trim())
        .header("Content-Type", "application/merge-patch+json")
        .body(patch_body(active).to_string())
        .send()
        .await?;
    anyhow::ensure!(
        resp.status().is_success(),
        "API server answered {}: {}",
        resp.status(),
        resp.text().await.unwrap_or_default()
    );
    Ok(())
}

/// Label this pod for its new role, in the background. Retries a few times
/// (the API server may be briefly unreachable during a node failure).
pub fn label_role(active: bool) {
    // Only the latest role change may write: a retry of an older one stops.
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    let mine = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(target) = target_from_env(|k| std::env::var(k).ok()) else {
        return;
    };
    tokio::spawn(async move {
        // Taking over: first take the label off the partner, so the Service
        // never has two "active" endpoints, then put it on this pod.
        if active && let Some(peer) = target.peer.clone() {
            match patch(&target, &peer, false).await {
                Ok(()) => tracing::info!("HA: labelled partner pod {peer} {LABEL}=standby"),
                Err(e) => tracing::warn!("HA: cannot label partner pod {peer}: {e:#}"),
            }
        }
        for attempt in 1..=5u32 {
            if GENERATION.load(Ordering::SeqCst) != mine {
                return;
            }
            match patch(&target, &target.pod, active).await {
                Ok(()) => {
                    tracing::info!(
                        "HA: labelled pod {} {LABEL}={}",
                        target.pod,
                        if active { "active" } else { "standby" }
                    );
                    return;
                }
                Err(e) => {
                    tracing::warn!(
                        "HA: cannot label pod {} (attempt {attempt}/5): {e:#}",
                        target.pod
                    );
                    tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn off_unless_asked() {
        assert_eq!(
            target_from_env(env(&[
                ("POD_NAME", "voltrus-0"),
                ("KUBERNETES_SERVICE_HOST", "10.0.0.1")
            ])),
            None
        );
    }

    #[test]
    fn target_from_the_downward_api() {
        let t = target_from_env(env(&[
            ("VOLTRUS_HA_LABEL_POD", "1"),
            ("POD_NAME", "voltrus-1"),
            ("POD_NAMESPACE", "scada"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
        ]))
        .unwrap();
        assert_eq!(t.api, "https://10.96.0.1:443");
        assert_eq!(t.namespace, "scada");
        assert_eq!(t.pod, "voltrus-1");
        assert_eq!(t.peer, None);
    }

    #[test]
    fn the_partner_pod_comes_from_the_entrypoint() {
        let t = target_from_env(env(&[
            ("VOLTRUS_HA_LABEL_POD", "1"),
            ("POD_NAME", "voltrus-1"),
            ("POD_NAMESPACE", "scada"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("HA_PEER_POD", "voltrus-0"),
        ]))
        .unwrap();
        assert_eq!(t.peer.as_deref(), Some("voltrus-0"));
        let own = target_from_env(env(&[
            ("VOLTRUS_HA_LABEL_POD", "1"),
            ("POD_NAME", "voltrus-1"),
            ("POD_NAMESPACE", "scada"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("HA_PEER_POD", "voltrus-1"),
        ]))
        .unwrap();
        assert_eq!(own.peer, None, "never its own pod");
    }

    #[test]
    fn ipv6_api_host_is_bracketed() {
        let t = target_from_env(env(&[
            ("VOLTRUS_HA_LABEL_POD", "true"),
            ("POD_NAME", "voltrus-0"),
            ("POD_NAMESPACE", "scada"),
            ("KUBERNETES_SERVICE_HOST", "fd00::1"),
        ]))
        .unwrap();
        assert_eq!(t.api, "https://[fd00::1]:443");
    }

    #[test]
    fn patch_sets_only_the_role_label() {
        assert_eq!(
            patch_body(true),
            serde_json::json!({"metadata": {"labels": {"voltrus.io/role": "active"}}})
        );
        assert_eq!(
            patch_body(false)["metadata"]["labels"][LABEL],
            serde_json::json!("standby")
        );
    }
}
