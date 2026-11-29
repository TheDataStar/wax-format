//! The Classroom group (deltd API §6.6): a teacher assigns one of their own
//! reading lists to a class, the class and its teacher see the lists
//! assigned to it, and the teacher sees, for each item on a list, which of
//! the class's students opened it and which completed it.
//!
//! * **Who is in a class** is `identityd`'s (`class_or_group`, Track F §3);
//!   whether someone may assign lists or see progress for a class is a
//!   scoped permission it checks (`lists.assign`, `progress.view`).
//! * **An assigned list is a copy** of the teacher's list as it was, kept in
//!   `deltd`'s store (contract §10: `/var/lib/deltos/deltd/`). Editing the
//!   teacher's own list later changes nothing a class was given.
//! * **The progress view asks only about the list's items.** `identityd`
//!   answers for exactly those pages and nothing else a student read; notes
//!   never leave the person's own store.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::{json, Value};

use crate::api::{invalid, not_signed_in, session_token, Api, Problem};
use crate::identity::Session;
use crate::personal::{ClassList, Store};
use crate::signin::{body_json, private_json, write_allowed, ConnInfo};

fn denied() -> Problem {
    Problem::new(StatusCode::FORBIDDEN, "permission_denied", "You are not allowed to do that.")
}
fn list_not_found() -> Problem {
    Problem::new(StatusCode::NOT_FOUND, "item_not_found", "No such list.")
}
fn internal() -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.")
}
fn no_store() -> Problem {
    Problem::new(StatusCode::SERVICE_UNAVAILABLE, "internal", "This server keeps no class lists.")
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static(allow));
    r
}

/// A class id as `identityd` keeps it (at most 64 characters, no control
/// characters).
fn valid_class(c: &str) -> bool {
    !c.is_empty() && c.chars().count() <= 64 && !c.chars().any(char::is_control)
}

fn list_json(l: &ClassList) -> Value {
    json!({
        "id": l.id, "name": l.name, "assigned_at": l.assigned_at,
        "items": l.items.iter().map(|i| json!({ "pack": i.pack, "path": i.path, "title": i.title })).collect::<Vec<_>>(),
    })
}

impl Api {
    /// Answer a `/classes/{id}/lists...` request, or `None` for any other path.
    pub(crate) async fn classes(
        &self,
        method: &Method,
        segs: &[&str],
        headers: &HeaderMap,
        body: &[u8],
        conn: &ConnInfo,
    ) -> Option<Response<Body>> {
        let raw = match segs {
            ["classes", c, "lists", ..] => *c,
            _ => return None,
        };
        let class = percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned();
        let m = method.as_str();
        let r = match (&segs[3..], m) {
            ([], "GET") => self.class_lists_get(&class, headers, conn).await,
            ([], "POST") => self.class_lists_assign(&class, headers, body, conn).await,
            ([], _) => return Some(method_not_allowed("GET, POST")),
            ([id], "DELETE") => self.class_lists_unassign(&class, id, headers, conn).await,
            ([_], _) => return Some(method_not_allowed("DELETE")),
            ([id, "progress"], "GET") => self.class_list_progress(&class, id, headers, conn).await,
            ([_, "progress"], _) => return Some(method_not_allowed("GET")),
            _ => return None,
        };
        Some(r.unwrap_or_else(Problem::response))
    }

    fn class_session(&self, class: &str, headers: &HeaderMap) -> Result<(String, Session, Arc<Store>), Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        if !valid_class(class) {
            return Err(invalid("not a class id"));
        }
        let store = self.personal.clone().ok_or_else(no_store)?;
        Ok((token, session, store))
    }

    /// Ask `identityd` whether the person holds `permission` for `class`.
    async fn holds_for(&self, token: &str, permission: &str, class: &str) -> Result<bool, Problem> {
        let req = json!({ "call": "holds", "token": token, "permission": permission, "scope": class });
        Ok(self.ident_call(req).await? == Value::Bool(true))
    }

    async fn ident_call(&self, req: Value) -> Result<Value, Problem> {
        let ident = Arc::clone(&self.ident);
        tokio::task::spawn_blocking(move || ident.call(&req))
            .await
            .map_err(|_| internal())?
            .map_err(crate::admin::problem_of)
    }

    /// `GET /classes/{id}/lists`: for the class's members and its teachers.
    async fn class_lists_get(&self, class: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, session, store) = self.class_session(class, headers)?;
        let member = !session.guest && session.class_or_group.as_deref() == Some(class);
        if !member
            && !self.holds_for(&token, "lists.assign", class).await?
            && !self.holds_for(&token, "progress.view", class).await?
        {
            return Err(denied());
        }
        let class_s = class.to_string();
        let lists = tokio::task::spawn_blocking(move || store.class_lists(&class_s))
            .await
            .map_err(|_| internal())?
            .map_err(|e| internal().detail(e.to_string()))?;
        let items: Vec<Value> = lists.iter().map(list_json).collect();
        Ok(private_json(StatusCode::OK, &json!({ "items": items, "next": Value::Null }), conn, vec![]))
    }

    /// `POST /classes/{id}/lists` `{list_id}`: assign one of my own lists.
    async fn class_lists_assign(&self, class: &str, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, session, store) = self.class_session(class, headers)?;
        write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        if session.guest || !self.holds_for(&token, "lists.assign", class).await? {
            return Err(denied());
        }
        let b = body_json(headers, body)?;
        let list_id = b.get("list_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| invalid("list_id is required"))?;
        let (class_s, id, by) = (class.to_string(), list_id.to_string(), session.profile_id.clone());
        let assigned = tokio::task::spawn_blocking(move || -> Result<Option<ClassList>, crate::personal::StoreError> {
            let Some(mine) = store.list(&by, &id)? else { return Ok(None) };
            store.assign_list(&class_s, &by, &mine.name, &mine.items).map(Some)
        })
        .await
        .map_err(|_| internal())?
        .map_err(|e| internal().detail(e.to_string()))?
        .ok_or_else(list_not_found)?;
        Ok(private_json(StatusCode::CREATED, &list_json(&assigned), conn, vec![]))
    }

    /// `DELETE /classes/{id}/lists/{list}`: take an assigned list back.
    async fn class_lists_unassign(&self, class: &str, id: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, session, store) = self.class_session(class, headers)?;
        write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        if session.guest || !self.holds_for(&token, "lists.assign", class).await? {
            return Err(denied());
        }
        let (class_s, id) = (class.to_string(), id.to_string());
        let gone = tokio::task::spawn_blocking(move || store.unassign_list(&class_s, &id))
            .await
            .map_err(|_| internal())?
            .map_err(|e| internal().detail(e.to_string()))?;
        if !gone {
            return Err(list_not_found());
        }
        Ok(private_json(StatusCode::OK, &json!({ "removed": true }), conn, vec![]))
    }

    /// `GET /classes/{id}/lists/{list}/progress`: Secure, `progress.view`
    /// for the class; checked by `identityd`, which answers only for the
    /// list's own items.
    async fn class_list_progress(&self, class: &str, id: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, session, store) = self.class_session(class, headers)?;
        if !conn.https || !session.secure {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "secure_connection_required",
                "This needs a secure (HTTPS) connection, from a device with the box's certificate.",
            ));
        }
        let (class_s, id_s) = (class.to_string(), id.to_string());
        let list = tokio::task::spawn_blocking(move || store.class_list(&class_s, &id_s))
            .await
            .map_err(|_| internal())?
            .map_err(|e| internal().detail(e.to_string()))?;
        // the same answer for a list that is not there and one the person may not see
        let Some(list) = list else {
            return Err(if self.holds_for(&token, "progress.view", class).await? { list_not_found() } else { denied() });
        };
        let items: Vec<Value> = list.items.iter().map(|i| json!({ "pack_id": i.pack, "path": i.path })).collect();
        let req = json!({ "call": "class_progress", "ctx": self.ctx(headers, conn), "token": token, "class": class, "items": items });
        let p = self.ident_call(req).await?;
        let names: BTreeMap<&str, &Value> = p["members"]
            .as_array()
            .map(|m| m.iter().filter_map(|x| Some((x["profile_id"].as_str()?, &x["display_name"]))).collect())
            .unwrap_or_default();
        let who = |v: &Value| -> Vec<Value> {
            v.as_array()
                .map(|a| a.iter().filter_map(|p| p.as_str()).map(|p| json!({ "profile_id": p, "display_name": names.get(p) })).collect())
                .unwrap_or_default()
        };
        let rows: Vec<Value> = list
            .items
            .iter()
            .zip(p["items"].as_array().cloned().unwrap_or_default())
            .map(|(i, r)| {
                json!({ "pack": i.pack, "path": i.path, "title": i.title,
                        "opened": who(&r["opened"]), "completed": who(&r["completed"]) })
            })
            .collect();
        Ok(private_json(
            StatusCode::OK,
            &json!({ "list": { "id": list.id, "name": list.name, "assigned_at": list.assigned_at },
                     "members": p["members"], "items": rows }),
            conn,
            vec![],
        ))
    }
}
