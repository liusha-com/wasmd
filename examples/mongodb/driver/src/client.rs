use super::{Network, scram, wire};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bson::{Binary, Document, doc, spec::BinarySubtype};
use std::{io, time::Duration};
use wasmd_net::Stream;
use wire::invalid;

/// One direct MongoDB connection. A cancelled or partial transfer poisons it.
pub struct Client<'a> {
    network: &'a Network,
    stream: Stream,
    request_id: i32,
    ready: bool,
}

fn binary(text: &str) -> Binary {
    Binary {
        subtype: BinarySubtype::Generic,
        bytes: text.as_bytes().to_vec(),
    }
}

fn random() -> io::Result<String> {
    let mut nonce = [0; 24];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("secure randomness unavailable"))?;
    Ok(STANDARD.encode(nonce))
}

fn payload(reply: &Document, id: i32) -> io::Result<&str> {
    if reply.get_i32("conversationId") != Ok(id) {
        return Err(invalid("SCRAM conversation ID mismatch"));
    }
    let bytes = reply
        .get_binary_generic("payload")
        .map_err(|_| invalid("missing SCRAM payload"))?;
    if bytes.len() > 4096 {
        return Err(invalid("oversized SCRAM payload"));
    }
    std::str::from_utf8(bytes).map_err(|_| invalid("invalid SCRAM payload"))
}

impl<'a> Client<'a> {
    /// Connect to a directly addressed MongoDB 5.0+ endpoint.
    pub async fn connect(
        network: &'a Network,
        host: &str,
        port: u16,
        tls: bool,
    ) -> io::Result<Self> {
        let stream = Stream::connect(host, port, tls, Duration::from_secs(15))?;
        let mut client = Self {
            network,
            stream,
            request_id: 0,
            ready: true,
        };
        let hello = client
            .command(
                "admin",
                doc! {
                    "hello": 1,
                    "apiVersion": "1",
                    "client": {
                        "driver": { "name": "wasmd-mongodb", "version": env!("CARGO_PKG_VERSION") },
                        "os": { "type": "WASI", "architecture": "wasm32" }
                    }
                },
            )
            .await?;
        if hello.get_i32("maxWireVersion").unwrap_or(0) < 13 {
            return Err(invalid("requires MongoDB 5.0 or later"));
        }
        Ok(client)
    }

    /// Authenticate the connection using SCRAM-SHA-256.
    pub async fn authenticate(
        &mut self,
        database: &str,
        user: &str,
        password: &str,
    ) -> io::Result<()> {
        let nonce = random()?;
        let first = scram::first(user, &nonce);
        let reply = self
            .command(
                database,
                doc! {
                    "saslStart": 1, "mechanism": "SCRAM-SHA-256",
                    "payload": binary(&format!("n,,{first}")),
                    "options": { "skipEmptyExchange": true }
                },
            )
            .await?;
        let id = reply
            .get_i32("conversationId")
            .map_err(|_| invalid("missing SCRAM conversation ID"))?;
        let (proof, expected) = scram::proof(password, &nonce, &first, payload(&reply, id)?)?;
        let continue_with = |text: &str| {
            doc! {
                "saslContinue": 1, "conversationId": id, "payload": binary(text)
            }
        };
        let reply = self.command(database, continue_with(&proof)).await?;
        scram::verify(expected, payload(&reply, id)?)?;
        if !reply
            .get_bool("done")
            .map_err(|_| invalid("missing SCRAM state"))?
        {
            let end = self.command(database, continue_with("")).await?;
            if end.get_bool("done") != Ok(true) || !payload(&end, id)?.is_empty() {
                return Err(invalid("SCRAM exchange did not finish"));
            }
        }
        Ok(())
    }

    /// Execute one BSON document command and return its reply.
    pub async fn command(&mut self, database: &str, command: Document) -> io::Result<Document> {
        if !self.ready {
            return Err(invalid(
                "incomplete previous exchange, reconnect before retrying",
            ));
        }
        self.request_id = self.request_id.wrapping_add(1);
        let frame = wire::encode(self.request_id, database, command)?;
        self.ready = false;
        self.network.write(&mut self.stream, &frame).await?;
        let mut header = [0; wire::HEADER];
        self.network.read(&mut self.stream, &mut header).await?;
        let size = wire::body_len(self.request_id, &header)?;
        let mut payload = vec![0; size];
        self.network.read(&mut self.stream, &mut payload).await?;
        let reply = wire::decode(&payload)?;
        self.ready = true;
        Ok(reply)
    }

    /// Insert a unique probe document and verify it by querying its ID.
    pub async fn insert_and_find(
        &mut self,
        database: &str,
        collection: &str,
    ) -> io::Result<String> {
        let id = random()?;
        let item = doc! { "_id": &id, "source": "wasmd" };
        let result = self
            .command(
                database,
                doc! { "insert": collection, "documents": [item.clone()] },
            )
            .await?;
        if result.get_i32("n") != Ok(1) {
            return Err(invalid("insert was not acknowledged"));
        }
        let result = self
            .command(
                database,
                doc! {
                    "find": collection, "filter": { "_id": &id }, "limit": 1, "singleBatch": true
                },
            )
            .await?;
        let found = result
            .get_document("cursor")
            .ok()
            .and_then(|cursor| cursor.get_array("firstBatch").ok())
            .and_then(|batch| batch.first()?.as_document());
        if found != Some(&item) {
            return Err(invalid("find did not return the inserted document"));
        }
        Ok(id)
    }
}
