#[cfg(not(all(target_os = "wasi", not(target_env = "p1"))))]
fn main() {
    eprintln!("Build this guest for wasm32-wasip3 or wasm32-wasip2 and run it with wasmd.");
    std::process::exit(2);
}

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
fn main() -> std::io::Result<()> {
    use std::{env, io, time::Duration};
    use wasmd_mongodb::{Client, Network, bson::doc};

    let setting = |key, default: &str| env::var(key).unwrap_or_else(|_| default.to_owned());
    let host = setting("MONGO_HOST", "localhost");
    let port = setting("MONGO_PORT", "27017")
        .parse()
        .map_err(|_| io::Error::other("invalid MONGO_PORT"))?;
    let tls = setting("MONGO_TLS", "true")
        .parse()
        .map_err(|_| io::Error::other("MONGO_TLS must be true or false"))?;
    let database = setting("MONGO_DATABASE", "wasmd_demo");
    let network = Network::default();
    network.run(Duration::from_secs(120), async {
        let mut client = Client::connect(&network, &host, port, tls).await?;
        match (env::var("MONGO_USERNAME"), env::var("MONGO_PASSWORD")) {
            (Ok(user), Ok(password)) => {
                client
                    .authenticate(&setting("MONGO_AUTH_DB", "admin"), &user, &password)
                    .await?;
            }
            (Err(env::VarError::NotPresent), Err(env::VarError::NotPresent)) => {}
            _ => {
                return Err(io::Error::other(
                    "provide MONGO_USERNAME and MONGO_PASSWORD together",
                ));
            }
        }
        client.command(&database, doc! { "ping": 1 }).await?;
        println!("MongoDB ping succeeded");
        if setting("MONGO_INSERT", "0") == "1" {
            let id = client.insert_and_find(&database, "wasmd_probe").await?;
            println!("MongoDB insert and find succeeded, _id={id}");
        }
        Ok(())
    })
}
