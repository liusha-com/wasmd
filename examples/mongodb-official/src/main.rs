use mongodb::{
    Client,
    bson::{Document, doc, oid::ObjectId},
};
use std::env;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = mongodb::options_from_env().await?;
    let name = env::var("MONGO_DATABASE")
        .ok()
        .or_else(|| options.default_database.clone())
        .unwrap_or_else(|| "wasmd_demo".into());
    let client = Client::with_options(options)?;
    let db = client.database(&name);
    db.run_command(doc! { "ping": 1 }, None).await?;
    println!("MongoDB ping OK");
    if env::var("MONGO_INSERT").as_deref() == Ok("1") {
        let collection = db.collection::<Document>("wasmd_probe");
        let id = ObjectId::new();
        collection
            .insert_one(doc! { "_id": id, "driver": "mongodb" }, None)
            .await?;
        let found = collection
            .find_one(doc! { "_id": id }, None)
            .await?
            .ok_or("document missing")?;
        if found.get_str("driver")? != "mongodb" {
            return Err("unexpected document".into());
        }
        println!("insert_one + find_one OK {id}");
    }
    client.shutdown().await;
    Ok(())
}
