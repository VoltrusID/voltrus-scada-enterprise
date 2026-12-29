use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite;
use voltrus::cache::DeviceCache;
use voltrus::models::HubSite;
use voltrus::quality::Quality;
use voltrus::storage::Storage;

struct Backoff {
    attempt: u32,
    max_delay_ms: u64,
}

impl Backoff {
    fn new() -> Self {
        Self {
            attempt: 0,
            max_delay_ms: 60_000,
        }
    }

    fn reset(&mut self) {
        self.attempt = 0;
    }

    fn next(&mut self) -> u64 {
        let attempt = self.attempt.min(30);
        let delay = 1000 * 2u64.pow(attempt);
        self.attempt = self.attempt.saturating_add(1);
        delay.min(self.max_delay_ms)
    }
}

/// What the hub knows about one site's link right now (not persisted).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SiteLink {
    /// The WebSocket to the site is open and authenticated.
    pub connected: bool,
    /// Unix seconds of the last tag update received.
    pub last_message_at: Option<i64>,
    /// Tags the site sends, over this connection.
    pub tags: usize,
    /// Why the last attempt failed, until the next successful connect.
    pub last_error: Option<String>,
}

pub type SiteLinks = std::sync::Arc<dashmap::DashMap<i64, SiteLink>>;

/// Connect to a remote Voltrus instance via WebSocket and merge data into the local cache.
/// Every tag of the site goes to the hub device `{site_name}:default`, under its
/// original tag key.
pub async fn connect_site(site: HubSite, cache: DeviceCache, storage: Storage, links: SiteLinks) {
    let site_id = site.id;
    let site_name = site.name.clone();
    let mut backoff = Backoff::new();

    loop {
        let result = connect_and_stream(&site, &cache, &storage, &links).await;
        {
            let mut link = links.entry(site_id).or_default();
            link.connected = false;
            if let Err(e) = &result {
                link.last_error = Some(e.to_string());
            }
        }
        // The last values stay readable but are marked bad, so the hub never
        // shows a lost site's values as current.
        cache
            .set_status(
                &site_device_id(&site_name),
                voltrus::models::DeviceStatus::Offline,
            )
            .await;
        match result {
            Ok(()) => backoff.reset(),
            Err(e) => {
                tracing::warn!("Hub site '{}' (id={}) error: {}", site_name, site_id, e);
                let delay = backoff.next();
                tracing::info!("Hub site '{}' retrying in {}s", site_name, delay / 1000);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        }
    }
}

/// The hub device that holds every tag of a site.
pub fn site_device_id(site_name: &str) -> String {
    format!("{site_name}:default")
}

/// The WebSocket handshake request for a site: its `/api/v1/ws` with the API key.
pub fn site_request(site: &HubSite) -> anyhow::Result<tungstenite::handshake::client::Request> {
    let ws_url = format!(
        "{}/api/v1/ws",
        site.url
            .trim_end_matches('/')
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1)
    );
    // `into_client_request` adds the WebSocket handshake headers (key, version,
    // upgrade); a bare http::Request has none and every site refuses it.
    use tungstenite::client::IntoClientRequest;
    let mut request = ws_url.as_str().into_client_request()?;
    request.headers_mut().insert(
        "X-API-Key",
        tungstenite::http::HeaderValue::from_str(&site.api_key)
            .map_err(|_| anyhow::anyhow!("the API key holds characters a header cannot carry"))?,
    );
    Ok(request)
}

/// A site that sends nothing for this long is asked for a sign of life.
const PING_AFTER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// A site that has not even answered that for this long is gone: a cut network
/// path does not close the connection, and its values would stay good.
const SILENT_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 45 });
/// A site sends all its tags with its first update after every 5 s. A tag that
/// is not in the updates for this long was deleted there.
const TAG_GONE_AFTER: Duration = Duration::from_secs(30);

/// The data quality a site names. A name this hub does not know (from a newer
/// site) is never taken as good.
fn site_quality(name: &str) -> Quality {
    serde_json::from_value(name.into()).unwrap_or(if name.starts_with("uncertain") {
        Quality::Uncertain
    } else {
        Quality::Bad
    })
}

/// A tag as the site sent it: key, value and quality. A tag without a reading
/// has the value NaN, which arrives here as null.
fn site_reading(entry: &serde_json::Value) -> Option<(&str, f64, Quality)> {
    let text = |field: &str| entry.get(field).and_then(|v| v.as_str());
    let key = text("tag_id").filter(|key| !key.is_empty())?;
    let value = entry
        .get("value")
        .and_then(|v| v.as_f64())
        .unwrap_or(f64::NAN);
    let quality = match text("data_quality") {
        Some(name) => site_quality(name),
        // Sites older than data quality only have the tag's status.
        None if text("quality") == Some("offline") => Quality::BadCommFailure,
        None => Quality::implied_by(value),
    };
    // Without a number there is nothing usable, whatever the site calls it.
    let quality = if value.is_finite() || quality.is_bad() {
        quality
    } else {
        Quality::Bad
    };
    Some((key, value, quality))
}

/// The tags a site sends, each with when it last did.
#[derive(Default)]
struct SiteTags(HashMap<String, Instant>);

impl SiteTags {
    /// Note the tags of an update; returns those the site no longer has.
    fn note<'a>(&mut self, keys: impl Iterator<Item = &'a str>, now: Instant) -> Vec<String> {
        for key in keys {
            match self.0.get_mut(key) {
                Some(last) => *last = now,
                None => {
                    self.0.insert(key.to_string(), now);
                }
            }
        }
        let gone: Vec<String> = self
            .0
            .iter()
            .filter(|(_, last)| now.duration_since(**last) > TAG_GONE_AFTER)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &gone {
            self.0.remove(key);
        }
        gone
    }
}

/// Put a site's tags in the hub's cache. An update carries only the tags that
/// changed: the others keep their value and quality.
async fn store_update<'a>(
    cache: &DeviceCache,
    device_id: &str,
    tags: &mut SiteTags,
    entries: impl IntoIterator<Item = &'a serde_json::Value>,
) {
    let mut readings: Vec<(&str, f64, Quality, Option<i64>)> = entries
        .into_iter()
        .filter_map(site_reading)
        .map(|(key, value, quality)| (key, value, quality, None))
        .collect();
    if readings.is_empty() {
        return;
    }
    let gone = tags.note(readings.iter().map(|r| r.0), Instant::now());
    let no_value = site_quality("bad_no_value");
    readings.extend(
        gone.iter()
            .map(|key| (key.as_str(), f64::NAN, no_value, None)),
    );
    cache.merge_readings(device_id, readings).await;
}

async fn connect_and_stream(
    site: &HubSite,
    cache: &DeviceCache,
    storage: &Storage,
    links: &SiteLinks,
) -> anyhow::Result<()> {
    let request = site_request(site)?;
    let ws_url = request.uri().to_string();
    let device_id = site_device_id(&site.name);
    let mut last_seen_update = Instant::now();

    let (mut ws_stream, _) = tokio_tungstenite::connect_async(request).await?;

    tracing::info!("Hub site '{}' connected to {}", site.name, ws_url);
    let mut tags = SiteTags::default();
    let mut last_heard = Instant::now();

    loop {
        let msg = match tokio::time::timeout(PING_AFTER, ws_stream.next()).await {
            Ok(Some(msg)) => msg,
            Ok(None) => break,
            Err(_) => {
                if last_heard.elapsed() >= SILENT_LIMIT {
                    anyhow::bail!("no answer for {} s", SILENT_LIMIT.as_secs());
                }
                ws_stream
                    .send(tungstenite::Message::Ping(Default::default()))
                    .await?;
                continue;
            }
        };
        last_heard = Instant::now();
        match msg {
            Ok(tungstenite::Message::Binary(data)) => {
                let parsed: serde_json::Value = match rmp_serde::from_slice(&data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                let msg_type = parsed.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if msg_type == "AuthError" {
                    let why = parsed
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("rejected");
                    anyhow::bail!("site refused the API key: {why}");
                }
                if msg_type == "AuthOk" {
                    links.entry(site.id).or_default().connected = true;
                    if let Some(mut link) = links.get_mut(&site.id) {
                        link.last_error = None;
                    }
                    if let Err(e) = storage.update_hub_site_last_seen(site.id).await {
                        tracing::warn!("hub site '{}': last_seen: {e}", site.name);
                    }
                    last_seen_update = Instant::now();
                }

                match msg_type {
                    "TagUpdateBatch" => {
                        if let Some(updates) = parsed.get("updates").and_then(|u| u.as_array()) {
                            store_update(cache, &device_id, &mut tags, updates).await;
                            note_message(links, site.id, tags.0.len());
                        }
                    }
                    "TagUpdate" => {
                        store_update(cache, &device_id, &mut tags, [&parsed]).await;
                        note_message(links, site.id, tags.0.len());
                    }
                    _ => {}
                }
            }
            Ok(tungstenite::Message::Close(_)) => {
                anyhow::bail!("WebSocket closed for site '{}'", site.name);
            }
            Ok(_) => {}
            Err(e) => {
                anyhow::bail!("WebSocket error for site '{}': {}", site.name, e);
            }
        }

        // Update last_seen every 15 seconds while data flows
        if last_seen_update.elapsed() >= Duration::from_secs(15) {
            if let Err(e) = storage.update_hub_site_last_seen(site.id).await {
                tracing::warn!(
                    "Failed to update last_seen for hub site '{}': {}",
                    site.name,
                    e
                );
            }
            last_seen_update = Instant::now();
        }
    }

    anyhow::bail!("WebSocket stream ended for site '{}'", site.name);
}

fn note_message(links: &SiteLinks, site_id: i64, tags: usize) {
    let mut link = links.entry(site_id).or_default();
    // A site that sends data is connected even if its AuthOk was missed.
    link.connected = true;
    link.last_message_at = Some(voltrus::timeutil::now_secs());
    link.tags = tags;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_request_is_a_websocket_handshake_with_the_key() {
        let site = HubSite {
            id: 1,
            name: "A".into(),
            url: "https://plant-a.example.com/".into(),
            api_key: "k123".into(),
            enabled: true,
            last_seen: None,
            created_at: 0,
        };
        let req = site_request(&site).unwrap();
        assert_eq!(req.uri().to_string(), "wss://plant-a.example.com/api/v1/ws");
        for h in [
            "sec-websocket-key",
            "sec-websocket-version",
            "upgrade",
            "connection",
            "host",
        ] {
            assert!(req.headers().contains_key(h), "missing {h}");
        }
        assert_eq!(req.headers()["x-api-key"], "k123");
        let bad = HubSite {
            api_key: "bad\nkey".into(),
            ..site
        };
        assert!(site_request(&bad).is_err());
    }

    #[test]
    fn test_backoff_increases() {
        let mut b = Backoff::new();
        let d1 = b.next();
        let d2 = b.next();
        assert!(d2 > d1);
    }

    #[test]
    fn test_backoff_resets() {
        let mut b = Backoff::new();
        let d1 = b.next();
        let d2 = b.next();
        assert!(d2 > d1);
        b.reset();
        let d3 = b.next();
        assert_eq!(d1, d3);
    }

    #[test]
    fn test_backoff_max_delay() {
        let mut b = Backoff::new();
        for _ in 0..50 {
            b.next();
        }
        let delay = b.next();
        assert!(delay <= b.max_delay_ms);
    }

    #[test]
    fn a_quality_this_hub_does_not_know_is_not_good() {
        assert_eq!(site_quality("good"), Quality::Good);
        assert_eq!(site_quality("uncertain_stale"), Quality::UncertainStale);
        assert_eq!(site_quality("bad_comm_failure"), Quality::BadCommFailure);
        assert_eq!(site_quality("uncertain_new_kind"), Quality::Uncertain);
        assert!(site_quality("bad_new_kind").is_bad());
        assert!(site_quality("surprise").is_bad());
        assert!(site_quality("bad_no_value").is_bad());
    }

    #[test]
    fn a_tag_the_site_stops_sending_is_gone_after_a_while() {
        let (t0, mut tags) = (Instant::now(), SiteTags::default());
        let at = |secs| t0 + Duration::from_secs(secs);
        assert!(tags.note(["a", "b"].into_iter(), at(0)).is_empty());
        assert!(tags.note(["a"].into_iter(), at(20)).is_empty());
        // A quiet site: nothing was sent for minutes, then every tag at once.
        assert!(tags.note(["a", "b"].into_iter(), at(300)).is_empty());
        assert_eq!(tags.note(["a"].into_iter(), at(331)), ["b"]);
        assert!(
            tags.note(["a"].into_iter(), at(332)).is_empty(),
            "told once"
        );
    }

    // A site and the hub's link to it, over a real WebSocket.

    use voltrus::ws_types::{ServerMessage, TagUpdateEntry};

    /// One tag as a site sends it; `data_quality` is absent from old sites.
    fn tag(id: &str, value: f64, status: &str, data_quality: Option<&str>) -> TagUpdateEntry {
        TagUpdateEntry {
            tag_id: id.into(),
            value,
            quality: status.into(),
            ts: 1,
            simulated: false,
            data_quality: data_quality.map(Into::into),
            ts_ms: None,
        }
    }

    fn good(id: &str, value: f64) -> TagUpdateEntry {
        tag(id, value, "normal", Some("good"))
    }

    /// The hub's side of a site that sends what the test tells it to.
    struct Link {
        cache: DeviceCache,
        links: SiteLinks,
        site: tokio::sync::mpsc::UnboundedSender<Vec<TagUpdateEntry>>,
        hub: tokio::task::JoinHandle<()>,
    }

    impl Drop for Link {
        fn drop(&mut self) {
            self.hub.abort();
        }
    }

    impl Link {
        /// `answers`: whether the site reads the connection, and so answers pings.
        async fn new(answers: bool) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let site = HubSite {
                id: 1,
                name: "A".into(),
                url: format!("http://{}", listener.local_addr().unwrap()),
                api_key: "k".into(),
                enabled: true,
                last_seen: None,
                created_at: 0,
            };
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<TagUpdateEntry>>();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                // One connection only: a retry of the hub is refused.
                drop(listener);
                let (mut sink, mut from_hub) = tokio_tungstenite::accept_async(stream)
                    .await
                    .unwrap()
                    .split();
                loop {
                    tokio::select! {
                        updates = rx.recv() => {
                            let Some(updates) = updates else { return };
                            let msg = ServerMessage::TagUpdateBatch { updates };
                            let bytes = rmp_serde::to_vec_named(&msg).unwrap();
                            sink.send(tungstenite::Message::binary(bytes)).await.unwrap();
                        }
                        frame = from_hub.next(), if answers => {
                            if !matches!(frame, Some(Ok(_))) { return }
                            sink.flush().await.ok();
                        }
                    }
                }
            });
            let (cache, links) = (DeviceCache::new(), SiteLinks::default());
            let hub = tokio::spawn(connect_site(
                site,
                cache.clone(),
                Storage::new_in_memory().unwrap(),
                links.clone(),
            ));
            Self {
                cache,
                links,
                site: tx,
                hub,
            }
        }

        /// Send an update and wait until the hub has it (`marker` comes with it).
        async fn send(&self, mut updates: Vec<TagUpdateEntry>, marker: f64) {
            updates.push(good("marker", marker));
            self.site.send(updates).unwrap();
            self.until("the update", async || {
                self.cache.get_device_metric("A:default", "marker").await == Some(marker)
            })
            .await;
        }

        async fn until(&self, what: &str, done: impl AsyncFn() -> bool) {
            let started = Instant::now();
            while !done().await {
                assert!(started.elapsed() < Duration::from_secs(10), "no {what}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        async fn quality(&self, tag: &str) -> &'static str {
            let reading = self.cache.get_reading("A:default", tag).await;
            reading.map_or("absent", |r| r.quality.as_str())
        }

        /// The value the hub's alarms act on, if any.
        async fn alarmable(&self, tag: &str) -> Option<f64> {
            let r = self.cache.get_reading("A:default", tag).await?;
            voltrus::alarm_eval::alarmable(Some(voltrus::alarm_eval::TagValue {
                value: r.value,
                quality: r.quality,
                ts_ms: r.ts_ms,
            }))
        }

        /// What the hub would put in its history now: `(tag, value)`, sorted.
        async fn history(&self) -> Vec<(String, f64)> {
            let mut rows: Vec<_> = voltrus::deadband::HistoryFilter::new()
                .select(&self.cache.get_all().await)
                .into_iter()
                .map(|(_, _, tag, value)| (tag, value))
                .filter(|(tag, _)| tag != "marker")
                .collect();
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            rows
        }
    }

    #[tokio::test]
    async fn a_site_tag_without_a_reading_is_not_a_good_zero() {
        let link = Link::new(true).await;
        link.send(
            vec![
                good("zero", 0.0),
                tag("unread", f64::NAN, "offline", Some("bad_no_value")),
                tag("lost", f64::NAN, "offline", Some("bad_comm_failure")),
                tag("held", 7.0, "normal", Some("uncertain_stale")),
                tag("odd", f64::NAN, "normal", Some("uncertain")),
            ],
            1.0,
        )
        .await;
        assert_eq!(link.quality("zero").await, "good", "a measured 0 stays one");
        assert!(link.quality("unread").await.starts_with("bad"));
        assert_eq!(link.quality("lost").await, "bad_comm_failure");
        assert_eq!(link.quality("held").await, "uncertain_stale");
        assert_eq!(link.quality("odd").await, "bad");
        for tag in ["unread", "lost", "held", "odd"] {
            assert_eq!(link.alarmable(tag).await, None, "{tag} raises no alarm");
        }
        assert_eq!(link.alarmable("zero").await, Some(0.0));
        assert_eq!(link.history().await, [("zero".to_string(), 0.0)]);
    }

    #[tokio::test]
    async fn a_good_tag_that_goes_bad_on_the_site_goes_bad_on_the_hub_and_back() {
        let link = Link::new(true).await;
        link.send(vec![good("t", 42.0)], 1.0).await;
        assert_eq!(link.alarmable("t").await, Some(42.0));
        let lost = tag("t", f64::NAN, "offline", Some("bad_comm_failure"));
        link.send(vec![lost], 2.0).await;
        assert_eq!(link.quality("t").await, "bad_comm_failure");
        assert_eq!(link.alarmable("t").await, None);
        assert!(link.history().await.is_empty(), "history shows a gap");
        link.send(vec![good("t", 43.0)], 3.0).await;
        assert_eq!(link.alarmable("t").await, Some(43.0));
    }

    #[tokio::test]
    async fn tags_an_update_does_not_carry_stay() {
        let link = Link::new(true).await;
        link.send(vec![good("steady", 5.0), good("busy", 1.0)], 1.0)
            .await;
        link.send(vec![good("busy", 2.0)], 2.0).await;
        assert_eq!(link.alarmable("steady").await, Some(5.0));
        assert_eq!(link.alarmable("busy").await, Some(2.0));
    }

    #[tokio::test]
    async fn a_site_older_than_data_quality_has_its_offline_tags_offline() {
        let link = Link::new(true).await;
        link.send(
            vec![
                tag("ok", 3.0, "warning", None),
                tag("lost", f64::NAN, "offline", None),
            ],
            1.0,
        )
        .await;
        assert_eq!(link.quality("ok").await, "good");
        assert_eq!(link.quality("lost").await, "bad_comm_failure");
        assert_eq!(link.history().await, [("ok".to_string(), 3.0)]);
    }

    #[tokio::test]
    async fn a_site_that_disconnects_has_no_good_values_on_the_hub() {
        let mut link = Link::new(true).await;
        link.send(vec![good("t", 42.0)], 1.0).await;
        // The site's end of the channel goes, and its connection with it.
        link.site = tokio::sync::mpsc::unbounded_channel().0;
        link.until("offline tag", async || {
            link.quality("t").await == "bad_comm_failure"
        })
        .await;
        assert_eq!(link.alarmable("t").await, None);
        assert!(link.history().await.is_empty());
    }

    #[tokio::test]
    async fn a_site_that_goes_silent_is_taken_as_lost_but_a_quiet_one_is_not() {
        let (silent, quiet) = (Link::new(false).await, Link::new(true).await);
        silent.send(vec![good("t", 42.0)], 1.0).await;
        quiet.send(vec![good("t", 42.0)], 1.0).await;
        silent
            .until("offline tag", async || {
                silent.quality("t").await == "bad_comm_failure"
            })
            .await;
        let why = silent.links.get(&1).unwrap().last_error.clone();
        assert!(why.is_some(), "the Hub screen says why");
        tokio::time::sleep(SILENT_LIMIT).await;
        assert_eq!(quiet.quality("t").await, "good", "it answers the pings");
    }
}
