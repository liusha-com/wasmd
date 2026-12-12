use super::routes::{self, Route, error};
use futures_util::TryStreamExt;
use mongodb::{
    Client, IndexModel,
    bson::{Bson, doc, oid::ObjectId},
    error::Result,
    options::{ClientOptions, FindOneAndUpdateOptions, FindOptions, ReturnDocument},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::env;
use wasmd_http::{Request, Response};

const COLLECTION: &str = "wasmd_http_jobs";

/// Kept by the worker for its entire lifetime. The driver owns the socket pool.
struct Backend {
    id: String,
    client: Client,
    database: String,
}

pub struct State {
    instance: String,
    requests: u64,
    backend: Option<Backend>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            instance: ObjectId::new().to_hex(),
            requests: 0,
            backend: None,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Job {
    #[serde(rename = "_id")]
    id: ObjectId,
    title: String,
    category: String,
}

impl Job {
    fn view(self) -> Value {
        json!({"id": self.id.to_hex(), "title": self.title, "category": self.category})
    }

    fn response(found: Option<Self>) -> Response {
        match found {
            Some(job) => Response::json(200, &job.view()),
            None => error(404, "job not found"),
        }
    }
}

impl Backend {
    async fn connect() -> Result<Self> {
        let uri = env::var("MONGO_URI").unwrap_or_else(|_| {
            "mongodb://localhost:27017/?directConnection=true&compressors=zlib".into()
        });
        let mut options = ClientOptions::parse(uri).await?;
        let database = env::var("MONGO_DATABASE")
            .ok()
            .or_else(|| options.default_database.clone())
            .unwrap_or_else(|| "wasmd_demo".into());
        // One request runs at a time on this worker. Other workers have independent pools.
        if options.max_pool_size.is_none() && options.min_pool_size.unwrap_or(0) <= 1 {
            options.max_pool_size = Some(1);
        }
        let client = Client::with_options(options)?;
        Ok(Self {
            id: ObjectId::new().to_hex(),
            client,
            database,
        })
    }

    async fn run(&self, operation: Route) -> Result<Response> {
        let db = self.client.database(&self.database);
        let jobs = db.collection::<Job>(COLLECTION);
        let ok = || Response::json(200, &json!({"ok": true}));
        let response = match operation {
            Route::Health => unreachable!("health is independent of MongoDB"),
            Route::Ping => {
                db.run_command(doc! {"ping": 1}, None).await?;
                ok()
            }
            Route::Create { title, category } => {
                let job = Job {
                    id: ObjectId::new(),
                    title,
                    category,
                };
                jobs.insert_one(&job, None).await?;
                Response::json(201, &job.view())
            }
            Route::Get(id) => {
                let id = ObjectId::parse_str(id).expect("validated job ID");
                Job::response(jobs.find_one(doc! {"_id": id}, None).await?)
            }
            Route::Update { id, title } => {
                let id = ObjectId::parse_str(id).expect("validated job ID");
                let options = FindOneAndUpdateOptions::builder()
                    .return_document(ReturnDocument::After)
                    .build();
                let job = jobs
                    .find_one_and_update(doc! {"_id": id}, doc! {"$set": {"title": title}}, options)
                    .await?;
                Job::response(job)
            }
            Route::List { page, limit } => {
                let options = FindOptions::builder()
                    .sort(doc! {"_id": -1})
                    .skip(u64::from(page - 1) * u64::from(limit))
                    .limit(i64::from(limit))
                    .build();
                let items: Vec<_> = jobs
                    .find(None, options)
                    .await?
                    .map_ok(Job::view)
                    .try_collect()
                    .await?;
                let total = jobs.count_documents(None, None).await?;
                Response::json(
                    200,
                    &json!({"items": items, "total": total, "page": page, "limit": limit}),
                )
            }
            Route::Categories => {
                let mut categories: Vec<_> = jobs
                    .distinct("category", None, None)
                    .await?
                    .into_iter()
                    .filter_map(|value| {
                        if let Bson::String(name) = value {
                            Some(name)
                        } else {
                            None
                        }
                    })
                    .collect();
                categories.sort();
                Response::json(200, &json!({"categories": categories}))
            }
            Route::Stats => {
                let pipeline = [
                    doc! {"$group": {"_id": "$category", "count": {"$sum": 1}}},
                    doc! {"$sort": {"_id": 1}},
                    doc! {"$project": {"_id": 0, "category": "$_id", "count": 1}},
                ];
                let categories: Vec<_> =
                    jobs.aggregate(pipeline, None).await?.try_collect().await?;
                Response::json(200, &json!({"categories": categories}))
            }
            Route::Indexes => {
                let index = IndexModel::builder().keys(doc! {"category": 1}).build();
                jobs.create_index(index, None).await?;
                ok()
            }
        };
        Ok(response)
    }
}

impl State {
    async fn dispatch(&mut self, request: Request) -> Result<Response> {
        let operation = match routes::parse(&request) {
            Ok(Route::Health) => return Ok(Response::json(200, &json!({"ok": true}))),
            Ok(operation) => operation,
            Err(response) => return Ok(response),
        };
        let backend = match &mut self.backend {
            Some(backend) => backend,
            None => self.backend.insert(Backend::connect().await?),
        };
        Ok(backend
            .run(operation)
            .await?
            .header("x-mongodb-client", &backend.id))
    }
}

pub async fn handle(state: &mut State, request: Request) -> Response {
    state.requests += 1;
    // A driver error may include credentials, server names or document contents.
    state
        .dispatch(request)
        .await
        .unwrap_or_else(|_| error(503, "database unavailable"))
        .header("x-wasmd-instance", &state.instance)
        .header("x-wasmd-requests", state.requests.to_string())
}
