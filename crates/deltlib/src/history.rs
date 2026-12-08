//! The box's health over time (`GET /api/v1/health`, Track F §6, WebOS
//! stage 28): what `deltos-healthd` keeps, read from its file opened
//! read-only, for Box settings' Overview and Health. An admin's, over HTTPS
//! (`admin.console`), like the rest of Box settings.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::json;

use crate::api::{invalid, Api, Problem};
use crate::signin::{private_json, ConnInfo};
use deltos_health::store::{Store, FULL_HOURS, KEPT_DAYS};
use deltos_health::INTERVAL_SECONDS;

/// At most this many points in one answer, whatever the span.
pub const MAX_POINTS: i64 = 288;

fn internal(e: impl ToString) -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.").detail(e.to_string())
}

/// The bucket for a span: whole minutes, at most [`MAX_POINTS`] points.
pub fn bucket_for(hours: i64) -> i64 {
    let per = (hours * 3600 + MAX_POINTS - 1) / MAX_POINTS;
    ((per + 59) / 60 * 60).max(60)
}

impl Api {
    pub(crate) async fn health_history(
        &self,
        method: &Method,
        q: &std::collections::BTreeMap<String, String>,
        headers: &HeaderMap,
        conn: &ConnInfo,
    ) -> Response<Body> {
        if *method != Method::GET && *method != Method::HEAD {
            let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
            r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET"));
            return r;
        }
        self.health_history_get(q, headers, conn).await.unwrap_or_else(Problem::response)
    }

    async fn health_history_get(
        &self,
        q: &std::collections::BTreeMap<String, String>,
        headers: &HeaderMap,
        conn: &ConnInfo,
    ) -> Result<Response<Body>, Problem> {
        self.admin_here(headers, conn)?;
        let hours = match q.get("hours") {
            None => 24,
            Some(h) => h.parse::<i64>().ok().filter(|h| (1..=KEPT_DAYS * 24).contains(h)).ok_or_else(|| invalid("hours is 1 to 2160"))?,
        };
        let bucket = bucket_for(hours);
        let path = self.health.clone();
        let now = deltos_health::now();
        let v = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
            let store = match path.as_deref().map(Store::open_read_only).transpose().map_err(|e| e.to_string())?.flatten() {
                Some(s) => s,
                None => return Ok(json!({ "running": false, "newest": null, "points": [], "events": [] })),
            };
            let since = now - hours * 3600;
            let newest = store.newest().map_err(|e| e.to_string())?;
            Ok(json!({
                // a history that stopped says the health service stopped
                "running": newest.is_some_and(|t| now - t <= 3 * INTERVAL_SECONDS as i64),
                "newest": newest,
                "points": store.history(since, bucket).map_err(|e| e.to_string())?,
                "events": store.events(since).map_err(|e| e.to_string())?,
            }))
        })
        .await
        .map_err(internal)?
        .map_err(internal)?;
        let mut v = v;
        v["hours"] = json!(hours);
        v["bucket_seconds"] = json!(bucket);
        v["interval_seconds"] = json!(INTERVAL_SECONDS);
        v["kept"] = json!({ "full_hours": FULL_HOURS, "days": KEPT_DAYS });
        Ok(private_json(StatusCode::OK, &v, conn, vec![]))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_span_is_cut_into_whole_minutes_and_at_most_288_points() {
        assert_eq!(super::bucket_for(1), 60);
        assert_eq!(super::bucket_for(24), 300);
        assert_eq!(super::bucket_for(48), 600);
        assert_eq!(super::bucket_for(24 * 90), 27000);
        for h in [1, 5, 24, 100, 2160] {
            assert!(h * 3600 / super::bucket_for(h) <= 288);
        }
    }
}
