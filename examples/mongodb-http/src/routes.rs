use serde::Deserialize;
use serde_json::json;
use wasmd_sdk::http::{Request, Response};

#[derive(Debug, PartialEq)]
pub enum Route {
    Health,
    Ping,
    Create { title: String, category: String },
    Get(String),
    Update { id: String, title: String },
    List { page: u32, limit: u32 },
    Categories,
    Stats,
    Indexes,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    title: String,
    category: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    title: String,
}

pub fn error(status: u16, message: &str) -> Response {
    Response::json(status, &json!({"error": message}))
}

fn validate(value: &str, max: usize) -> Result<String, Response> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > max || trimmed.chars().any(char::is_control) {
        return Err(error(400, "invalid job field"));
    }
    Ok(trimmed.to_owned())
}

fn pagination(query: &str) -> Result<Route, Response> {
    let mut page = None;
    let mut limit = None;
    let invalid = || error(400, "expected page 1..10000 and limit 1..100");
    if !query.is_empty() {
        for pair in query.split('&') {
            let (name, raw) = pair.split_once('=').ok_or_else(invalid)?;
            let value: u32 = raw.parse().map_err(|_| invalid())?;
            match name {
                "page" if page.is_none() && (1..=10_000).contains(&value) => page = Some(value),
                "limit" if limit.is_none() && (1..=100).contains(&value) => limit = Some(value),
                _ => return Err(invalid()),
            }
        }
    }
    Ok(Route::List {
        page: page.unwrap_or(1),
        limit: limit.unwrap_or(20),
    })
}

pub fn parse(request: &Request) -> Result<Route, Response> {
    if request.body.len() > 8192 {
        return Err(error(413, "body exceeds 8192 bytes"));
    }
    let invalid = |_| error(400, "invalid job JSON");
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => Ok(Route::Health),
        ("GET", "/ping") => Ok(Route::Ping),
        ("GET", "/categories") => Ok(Route::Categories),
        ("GET", "/stats") => Ok(Route::Stats),
        ("POST", "/indexes") => Ok(Route::Indexes),
        ("GET", "/jobs") => pagination(&request.query),
        ("POST", "/jobs") => {
            let job = request.json::<Create>().map_err(invalid)?;
            Ok(Route::Create {
                title: validate(&job.title, 200)?,
                category: validate(&job.category, 64)?,
            })
        }
        (method @ ("GET" | "PATCH"), path) if path.starts_with("/jobs/") => {
            let id = &path["/jobs/".len()..];
            if id.len() != 24 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(error(400, "invalid job ID"));
            }
            if method == "GET" {
                return Ok(Route::Get(id.to_ascii_lowercase()));
            }
            let update = request.json::<Update>().map_err(invalid)?;
            Ok(Route::Update {
                id: id.to_ascii_lowercase(),
                title: validate(&update.title, 200)?,
            })
        }
        _ => Err(error(404, "route not found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagination_is_bounded() {
        assert_eq!(pagination("").unwrap(), Route::List { page: 1, limit: 20 });
        assert_eq!(
            pagination("limit=5&page=3").unwrap(),
            Route::List { page: 3, limit: 5 }
        );
        for query in [
            "limit=0",
            "page=0",
            "page=10001",
            "limit=101",
            "page=1&page=2",
            "limit=-1",
            "filter=1",
        ] {
            assert_eq!(pagination(query).unwrap_err().status, 400);
        }
    }

    #[test]
    fn create_and_update_accept_only_known_fields_and_bounded_strings() {
        let mut request = Request {
            method: "POST".into(),
            path: "/jobs".into(),
            body: br#"{"title":" Engineer ","category":"Tech"}"#.to_vec(),
            ..Request::default()
        };
        assert_eq!(
            parse(&request).unwrap(),
            Route::Create {
                title: "Engineer".into(),
                category: "Tech".into()
            }
        );
        request.body = br#"{"title":"Engineer","category":"Tech","$where":"1"}"#.to_vec();
        assert_eq!(parse(&request).unwrap_err().status, 400);
        request.method = "PATCH".into();
        request.path = "/jobs/000000000000000000000001".into();
        for body in [
            r#"{"title":{"$ne":null}}"#,
            r#"{"title":"abc","category":"x"}"#,
            r#"{"title":"  "}"#,
        ] {
            request.body = body.as_bytes().to_vec();
            assert_eq!(parse(&request).unwrap_err().status, 400);
        }
        request.body = vec![0; 8193];
        assert_eq!(parse(&request).unwrap_err().status, 413);
    }

    #[test]
    fn invalid_ids_and_unknown_routes_are_rejected_before_database_access() {
        let mut request = Request {
            method: "GET".into(),
            path: "/jobs/bad".into(),
            ..Request::default()
        };
        assert_eq!(parse(&request).unwrap_err().status, 400);
        request.path = "/commands".into();
        assert_eq!(parse(&request).unwrap_err().status, 404);
    }
}
