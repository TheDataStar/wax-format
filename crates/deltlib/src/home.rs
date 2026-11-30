//! What everyone's home screen shows, as the admin chose it
//! (`docs/base-addons-admin.md` §8, "Home screen and notices"; WebOS stage
//! 19): packs featured first, and one notice to everyone.
//!
//! Decided under delegation (recorded in `docs/webos.md` stage 19):
//! * **Kept by `deltd`, in its catalog** (schema 3), beside the Guest choice
//!   per pack: it is about what the box offers, not the box's system, so it
//!   needs no `deltos-shelld` (as with pairing, `docs/fleet.md`).
//!   `set_home_screen` stays on shelld's list as the name of the permission
//!   it is held to (`content.install`).
//! * **At most 6 featured packs**, in the admin's order: one home-screen card.
//! * **One notice**, up to 200 characters (the dashboard's record table),
//!   shown to everyone, to signed-in people only (not Guest), or to one
//!   class (stage 21, once classes became records: the people whose class it
//!   is), until a time or until removed. Renaming the class carries the
//!   notice with it; removing the class removes the notice.
//! * Guest is never shown a featured pack Guest may not read.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::{json, Value};

use crate::api::{invalid, not_signed_in, session_token, Api, Problem};
use crate::signin::{body_json, private_json, write_allowed, ConnInfo};

pub const FEATURED_MAX: usize = 6;
pub const NOTICE_MAX: usize = 200;
const PERMISSION: &str = "content.install";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn internal(e: impl ToString) -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.").detail(e.to_string())
}

/// Check what an admin sent and put it in the kept shape.
fn checked(q: &Value, installed: &dyn Fn(&str) -> bool) -> Result<Value, Problem> {
    let featured = match q.get("featured") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => {
            let mut out: Vec<String> = vec![];
            for v in a {
                let id = v.as_str().ok_or_else(|| invalid("featured: pack ids"))?;
                if !installed(id) {
                    return Err(Problem::new(StatusCode::NOT_FOUND, "pack_not_found", "No such pack on this box.").detail(id.to_string()));
                }
                if !out.iter().any(|x| x == id) {
                    out.push(id.to_string());
                }
            }
            if out.len() > FEATURED_MAX {
                return Err(invalid(format!("featured: at most {FEATURED_MAX} packs")));
            }
            out
        }
        _ => return Err(invalid("featured: a list of pack ids")),
    };
    let notice = match q.get("notice") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Object(n)) => {
            let text = n.get("text").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if text.is_empty() || text.chars().count() > NOTICE_MAX || text.chars().any(|c| c.is_control() && c != '\n') {
                return Err(invalid(format!("notice.text: 1 to {NOTICE_MAX} characters")));
            }
            let audience = n.get("audience").and_then(Value::as_str).unwrap_or("everyone");
            if !matches!(audience, "everyone" | "signed_in" | "class") {
                return Err(invalid("notice.audience: everyone, signed_in or class"));
            }
            let class = if audience == "class" {
                match n.get("class").and_then(Value::as_str) {
                    Some(c) if !c.trim().is_empty() && c.len() <= 64 && !c.contains('/') && !c.chars().any(char::is_control) => json!(c),
                    _ => return Err(invalid("notice.class: the class it is for")),
                }
            } else {
                Value::Null
            };
            let until = match n.get("until") {
                None | Some(Value::Null) => Value::Null,
                Some(v) => match v.as_u64() {
                    Some(t) if t > now() => json!(t),
                    _ => return Err(invalid("notice.until: a time in the future, in seconds, or null")),
                },
            };
            json!({ "text": text, "audience": audience, "class": class, "until": until, "set_at": now() })
        }
        _ => return Err(invalid("notice: an object or null")),
    };
    Ok(json!({ "featured": featured, "notice": notice }))
}

/// What one person is shown: the featured packs they may read, and the
/// notice if it is for them and not over.
fn for_person(kept: &Value, guest: bool, class: Option<&str>, readable: &dyn Fn(&str) -> bool) -> Value {
    let featured: Vec<&str> =
        kept["featured"].as_array().map(|a| a.iter().filter_map(Value::as_str).filter(|id| readable(id)).collect()).unwrap_or_default();
    let n = &kept["notice"];
    let shown = n.is_object()
        && !(guest && n["audience"] == "signed_in")
        && (n["audience"] != "class" || (class.is_some() && n["class"].as_str() == class))
        && n["until"].as_u64().is_none_or(|t| t > now());
    json!({ "featured": featured, "notice": if shown { json!({ "text": n["text"], "set_at": n["set_at"] }) } else { Value::Null } })
}

impl Api {
    /// `GET /home` (anyone signed in, Guest included, plain HTTP too) and
    /// `PUT /home` (`content.install`, over HTTPS).
    pub(crate) async fn home(&self, method: &Method, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Response<Body> {
        let r = match *method {
            Method::GET | Method::HEAD => self.home_get(headers, conn).await,
            Method::PUT => self.home_put(headers, body, conn).await,
            _ => {
                let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
                r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, PUT"));
                return r;
            }
        };
        r.unwrap_or_else(Problem::response)
    }

    async fn kept_home(&self) -> Result<Value, Problem> {
        let lib = Arc::clone(&self.lib);
        let s = tokio::task::spawn_blocking(move || lib.home_screen()).await.map_err(internal)?.map_err(internal)?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({ "featured": [], "notice": null })))
    }

    async fn home_get(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        let kept = self.kept_home().await?;
        let snap = self.lib.snapshot();
        let readable = |id: &str| snap.by_uuid.get(id).is_some_and(|p| !session.guest || p.guest_accessible());
        let mut v = for_person(&kept, session.guest, session.class_or_group.as_deref(), &readable);
        // the editor's own view: everything as kept, for those who may change it
        if conn.https && session.secure && (session.permissions.contains("*") || session.permissions.contains(PERMISSION)) {
            v["settings"] = kept;
        }
        Ok(private_json(StatusCode::OK, &v, conn, vec![]))
    }

    async fn home_put(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        if !conn.https || !session.secure {
            return Err(crate::admin::secure_required());
        }
        if !(session.permissions.contains("*") || session.permissions.contains(PERMISSION)) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "permission_denied", "You are not allowed to do that."));
        }
        let q = body_json(headers, body)?;
        let snap = self.lib.snapshot();
        let kept = checked(&q, &|id| snap.by_uuid.contains_key(id))?;
        let (lib, s) = (Arc::clone(&self.lib), kept.to_string());
        tokio::task::spawn_blocking(move || lib.set_home_screen(&s)).await.map_err(internal)?.map_err(internal)?;
        Ok(private_json(StatusCode::OK, &json!({ "settings": kept }), conn, vec![]))
    }

    /// A class was renamed (`to` = `Some`) or removed (`None`): a notice for
    /// it follows it, or goes.
    pub(crate) async fn home_class_changed(&self, from: &str, to: Option<&str>) -> Result<(), Problem> {
        let mut kept = self.kept_home().await?;
        let n = &mut kept["notice"];
        if !(n["audience"] == "class" && n["class"].as_str() == Some(from)) {
            return Ok(());
        }
        match to {
            Some(t) => n["class"] = json!(t),
            None => *n = Value::Null,
        }
        let (lib, s) = (Arc::clone(&self.lib), kept.to_string());
        tokio::task::spawn_blocking(move || lib.set_home_screen(&s)).await.map_err(internal)?.map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_admin_sends_is_checked_and_kept_in_order() {
        let yes = |_: &str| true;
        let v = checked(&json!({ "featured": ["b", "a", "b"], "notice": { "text": "  Library closes at 4  " } }), &yes).unwrap();
        assert_eq!(v["featured"], json!(["b", "a"]));
        assert_eq!(v["notice"]["text"], "Library closes at 4");
        assert_eq!(v["notice"]["audience"], "everyone");
        let seven: Vec<String> = (0..7).map(|i| i.to_string()).collect();
        assert!(checked(&json!({ "featured": seven }), &yes).is_err());
        assert_eq!(checked(&json!({ "featured": ["x"] }), &|_| false).unwrap_err().code(), "pack_not_found");
        assert!(checked(&json!({ "notice": { "text": "x".repeat(201) } }), &yes).is_err());
        assert!(checked(&json!({ "notice": { "text": "" } }), &yes).is_err());
        assert!(checked(&json!({ "notice": { "text": "hi", "audience": "class" } }), &yes).is_err());
        assert!(checked(&json!({ "notice": { "text": "hi", "until": 5 } }), &yes).is_err());
        assert!(checked(&json!({ "notice": { "text": "hi", "audience": "class" } }), &yes).is_err(), "which class");
        let v = checked(&json!({ "notice": { "text": "hi", "audience": "class", "class": "5a" } }), &yes).unwrap();
        assert_eq!(v["notice"]["class"], "5a");
    }

    #[test]
    fn each_person_sees_what_is_for_them() {
        let kept = json!({ "featured": ["open", "closed"], "notice": { "text": "Hi", "audience": "signed_in", "until": null, "set_at": 1 } });
        let guest_reads = |id: &str| id == "open";
        let v = for_person(&kept, true, None, &guest_reads);
        assert_eq!(v["featured"], json!(["open"]));
        assert_eq!(v["notice"], Value::Null, "a notice for signed-in people is not shown to Guest");
        let v = for_person(&kept, false, None, &|_| true);
        assert_eq!(v["featured"], json!(["open", "closed"]));
        assert_eq!(v["notice"]["text"], "Hi");
        let over = json!({ "featured": [], "notice": { "text": "Old", "audience": "everyone", "until": 10, "set_at": 1 } });
        assert_eq!(for_person(&over, false, None, &|_| true)["notice"], Value::Null, "a notice past its time is not shown");
        let k = json!({ "featured": [], "notice": { "text": "Trip", "audience": "class", "class": "5a", "until": null, "set_at": 1 } });
        assert_eq!(for_person(&k, false, Some("5a"), &|_| true)["notice"]["text"], "Trip");
        assert_eq!(for_person(&k, false, Some("6b"), &|_| true)["notice"], Value::Null, "another class does not see it");
        assert_eq!(for_person(&k, false, None, &|_| true)["notice"], Value::Null, "nor someone in no class");
    }
}
