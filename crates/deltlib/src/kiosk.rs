//! How the box's own screen starts (`docs/base-addons-admin.md` §8, "Box
//! screen (kiosk)"; WebOS stage 22): the screen plugged into the box, whose
//! browser reaches `deltd` over loopback (`docs/identityd.md` §5).
//!
//! Decided under delegation (recorded in `docs/webos.md` stage 22):
//! * **One screen per box.** "The box's own screen" is a request from
//!   loopback, so a box has exactly one; naming screens waits for a box with
//!   more than one display, and `add_kiosk` / `remove_kiosk` stay unbuilt.
//! * **Kept by `deltd`, in its catalog** (schema 4), beside the home screen:
//!   it changes what the screen shows, nothing of the box's system, so no
//!   `deltos-shelld` action.
//! * **Three choices:** the class whose names the tap list shows (Guest's
//!   tile stays when Guest access is on), the app that opens after someone
//!   signs in, and Simple mode (every app full screen, as on a tablet).
//! * Read on the screen itself, or by an admin over HTTPS; set by an admin
//!   over HTTPS (`admin.console`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::{json, Value};

use crate::api::{invalid, not_signed_in, session_token, Api, Problem};
use crate::signin::{body_json, private_json, write_allowed, ConnInfo};

/// The apps the screen may open after sign-in.
pub const OPENS: &[&str] = &["home", "library", "search", "saved", "classroom"];

fn internal(e: impl ToString) -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.").detail(e.to_string())
}

fn defaults() -> Value {
    json!({ "class": null, "opens": "home", "simple": false })
}

/// Check what an admin sent and put it in the kept shape.
fn checked(q: &Value) -> Result<Value, Problem> {
    let class = match q.get("class") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(c)) if !c.trim().is_empty() && c.len() <= 64 && !c.contains('/') && !c.chars().any(char::is_control) => json!(c),
        _ => return Err(invalid("class: a class's name, or null for everyone")),
    };
    let opens = match q.get("opens") {
        None | Some(Value::Null) => "home",
        Some(Value::String(o)) if OPENS.contains(&o.as_str()) => o.as_str(),
        _ => return Err(invalid(format!("opens: one of {}", OPENS.join(", ")))),
    };
    let simple = match q.get("simple") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(invalid("simple: true or false")),
    };
    Ok(json!({ "class": class, "opens": opens, "simple": simple }))
}

/// Keep only the tap-list entries the screen's class shows: that class's
/// people, and Guest.
pub(crate) fn tap_filter(items: Value, kept: &Value) -> Value {
    let Some(class) = kept["class"].as_str() else { return items };
    match items {
        Value::Array(a) => Value::Array(
            a.into_iter().filter(|e| e["guest"] == true || e["class_or_group"].as_str() == Some(class)).collect(),
        ),
        other => other,
    }
}

impl Api {
    /// `GET /box-screen` (on the box's own screen, or an admin over HTTPS)
    /// and `PUT /box-screen` (`admin.console`, over HTTPS).
    pub(crate) async fn box_screen(&self, method: &Method, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Response<Body> {
        let r = match *method {
            Method::GET | Method::HEAD => self.box_screen_get(headers, conn).await,
            Method::PUT => self.box_screen_put(headers, body, conn).await,
            _ => {
                let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
                r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, PUT"));
                return r;
            }
        };
        r.unwrap_or_else(Problem::response)
    }

    /// The settings as kept, or the defaults.
    pub(crate) async fn kept_box_screen(&self) -> Result<Value, Problem> {
        let lib = Arc::clone(&self.lib);
        let s = tokio::task::spawn_blocking(move || lib.box_screen()).await.map_err(internal)?.map_err(internal)?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(defaults))
    }

    pub(crate) fn admin_here(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<crate::identity::Session, Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        if !conn.https || !session.secure {
            return Err(crate::admin::secure_required());
        }
        if !(session.permissions.contains("*") || session.permissions.contains("admin.console")) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "permission_denied", "You are not allowed to do that."));
        }
        Ok(session)
    }

    async fn box_screen_get(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        if !conn.kiosk() {
            self.admin_here(headers, conn)?;
        }
        let mut v = self.kept_box_screen().await?;
        v["this_screen"] = json!(conn.kiosk());
        Ok(private_json(StatusCode::OK, &v, conn, vec![]))
    }

    async fn box_screen_put(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let session = self.admin_here(headers, conn)?;
        write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        let kept = checked(&body_json(headers, body)?)?;
        self.store_box_screen(&kept).await?;
        Ok(private_json(StatusCode::OK, &kept, conn, vec![]))
    }

    async fn store_box_screen(&self, kept: &Value) -> Result<(), Problem> {
        let (lib, s) = (Arc::clone(&self.lib), kept.to_string());
        tokio::task::spawn_blocking(move || lib.set_box_screen(&s)).await.map_err(internal)?.map_err(internal)
    }

    /// A class was renamed (`Some`) or removed (`None`): the screen follows
    /// it, or shows everyone again.
    pub(crate) async fn box_screen_class_changed(&self, from: &str, to: Option<&str>) -> Result<(), Problem> {
        let mut kept = self.kept_box_screen().await?;
        if kept["class"].as_str() != Some(from) {
            return Ok(());
        }
        kept["class"] = to.map(|t| json!(t)).unwrap_or(Value::Null);
        self.store_box_screen(&kept).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_admin_sends_is_checked() {
        assert_eq!(checked(&json!({})).unwrap(), defaults());
        let v = checked(&json!({ "class": "5a", "opens": "library", "simple": true })).unwrap();
        assert_eq!(v, json!({ "class": "5a", "opens": "library", "simple": true }));
        assert!(checked(&json!({ "opens": "admin" })).is_err(), "Box settings is never what a shared screen opens to");
        assert!(checked(&json!({ "class": "a/b" })).is_err());
        assert!(checked(&json!({ "simple": "yes" })).is_err());
    }

    #[test]
    fn the_tap_list_shows_the_screens_class_and_guest() {
        let items = json!([
            { "profile_id": "1", "class_or_group": "5a", "guest": false },
            { "profile_id": "2", "class_or_group": "6b", "guest": false },
            { "profile_id": "3", "class_or_group": null, "guest": true },
        ]);
        let ids = |v: Value| v.as_array().unwrap().iter().map(|e| e["profile_id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(tap_filter(items.clone(), &defaults())), ["1", "2", "3"]);
        assert_eq!(ids(tap_filter(items, &json!({ "class": "5a" }))), ["1", "3"]);
    }
}
