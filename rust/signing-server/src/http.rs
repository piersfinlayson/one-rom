// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

//! The server's HTTP interface.
//!
//! A key's URL is `https://HOST:PORT/v1/ID`, where `ID` is the key's ID.
//! - `GET <key URL>/public-key` returns the key's 32-byte public key.
//! - `POST <key URL>/sign` returns the 64-byte signature of a commissioning
//!   instance. The PIN is provided in `Authorization: Bearer PIN`. The
//!   instance's values are provided as JSON in the request body. The server
//!   adds a line for the signature to the private record before returning it.
//!   Unless the body's `dry_run` is true it adds one to the public record too.

use std::error::Error as StdError;
use std::net::SocketAddr;

use http_body_util::Full;
use hyper::body::{Body, Bytes, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use log::{error, info};
use onerom_config::hw::{Board, BoardSize};
use onerom_metadata::otp::{BuildError, CommissioningValues, parse_chip_id};
use onerom_metadata::{
    COMMISSIONING_BATCH_MAX_LEN, COMMISSIONING_MANUFACTURER_MAX_LEN, COMMISSIONING_REVISION_MAX_LEN,
};
use piers_rocks_signing_server::http::{
    Handler, bearer, bytes, method_not_allowed, read_body, sign, text, unauthorized,
};
use piers_rocks_signing_server::keys::KeyId;
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::keys::Keys;
use crate::record::{self, Added, PrivateLine, PrivateRecord, PublicRecord, RequestType};

pub use piers_rocks_signing_server::http::serve;

/// The largest `/sign` request body. A valid one is under 2KB.
const MAX_BODY: usize = 16 * 1024;

/// The body of a `/sign` request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignRequest {
    /// The chip's CHIPID, as `format_chip_id` writes it.
    chip_id: String,
    board: String,
    /// Omitted by a CLI before v0.6.0, and its instance doesn't have a size.
    size: Option<BoardSize>,
    revision: Option<String>,
    manufacturer: String,
    /// The UTC commissioning date, `YYYYMMDD`.
    date: String,
    batch: Option<String>,
    /// Whether the signature is returned without being added to the public
    /// record. It's still added to the private record.
    #[serde(default)]
    dry_run: bool,
}

/// The signing server.
pub struct Server {
    keys: Keys,
    public: PublicRecord,
    private: PrivateRecord,
    /// Held while a signature is made and recorded so requests are handled one
    /// at a time.
    signing: Mutex<()>,
}

impl Server {
    pub fn new(keys: Keys, public: PublicRecord, private: PrivateRecord) -> Self {
        Self {
            keys,
            public,
            private,
            signing: Mutex::new(()),
        }
    }

    /// The response to `request` from `peer`.
    pub async fn handle<B>(&self, request: Request<B>, peer: SocketAddr) -> Response<Full<Bytes>>
    where
        B: Body<Data = Bytes>,
        B::Error: Into<Box<dyn StdError + Send + Sync>>,
    {
        let (id, endpoint) = match request.uri().path().split('/').collect::<Vec<_>>()[..] {
            ["", "v1", id, endpoint] => (u16::parse(id), endpoint),
            _ => return text(StatusCode::NOT_FOUND, "the path doesn't exist"),
        };
        let Some((id, key)) = id.and_then(|id| Some((id, self.keys.get(&id)?))) else {
            return text(StatusCode::NOT_FOUND, "the key doesn't exist");
        };
        match (endpoint, request.method()) {
            ("public-key", &Method::GET) => bytes(key.public().as_bytes().to_vec()),
            ("public-key", _) => method_not_allowed("GET"),
            ("sign", &Method::POST) => self.sign(id, request, peer).await,
            ("sign", _) => method_not_allowed("POST"),
            _ => text(StatusCode::NOT_FOUND, "the path doesn't exist"),
        }
    }

    /// Key `id`'s signature of the values in `request`. It's added to the
    /// private record before it's returned. Except for a dry run it's added to
    /// the public record too.
    async fn sign<B>(&self, id: u16, request: Request<B>, peer: SocketAddr) -> Response<Full<Bytes>>
    where
        B: Body<Data = Bytes>,
        B::Error: Into<Box<dyn StdError + Send + Sync>>,
    {
        let Some(pin) = bearer(request.headers()).map(str::to_owned) else {
            return unauthorized("the PIN must be provided in Authorization: Bearer PIN");
        };
        let body = match read_body(request.into_body(), MAX_BODY).await {
            Ok(body) => body,
            Err(response) => return *response,
        };
        let request: SignRequest = match serde_json::from_slice(&body) {
            Ok(request) => request,
            Err(error) => {
                return text(
                    StatusCode::BAD_REQUEST,
                    format!("the request isn't valid: {error}"),
                );
            }
        };
        let Some(chip_id) = parse_chip_id(&request.chip_id) else {
            return text(
                StatusCode::BAD_REQUEST,
                "chip_id isn't 16 uppercase hex digits",
            );
        };
        let Some(board) = Board::try_from_str(&request.board) else {
            return text(
                StatusCode::BAD_REQUEST,
                format!("unknown board {}", request.board),
            );
        };
        let mut builder =
            CommissioningValues::builder(board, &request.manufacturer, &request.date, id);
        if let Some(size) = request.size {
            builder = builder.size(size);
        }
        if let Some(revision) = &request.revision {
            builder = builder.revision(revision);
        }
        if let Some(batch) = &request.batch {
            builder = builder.batch(batch);
        }
        let values = match builder.build() {
            Ok(values) => values,
            Err(BuildError::EmptyManufacturer) => {
                return text(StatusCode::BAD_REQUEST, "manufacturer is empty");
            }
            Err(BuildError::BadManufacturer) => {
                return text(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "manufacturer must be up to {COMMISSIONING_MANUFACTURER_MAX_LEN} printable ASCII characters without '*' or a leading or trailing space"
                    ),
                );
            }
            Err(BuildError::BadDate) => {
                return text(StatusCode::BAD_REQUEST, "date isn't 8 digits, YYYYMMDD");
            }
            Err(BuildError::BadRevision) => {
                return text(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "revision must be 1 to {COMMISSIONING_REVISION_MAX_LEN} printable ASCII characters without a leading or trailing space"
                    ),
                );
            }
            Err(BuildError::BadBatch) => {
                return text(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "batch must be 1 to {COMMISSIONING_BATCH_MAX_LEN} printable ASCII characters without a leading or trailing space"
                    ),
                );
            }
            Err(BuildError::DoesNotFit) => {
                return text(
                    StatusCode::BAD_REQUEST,
                    "the values don't fit the commissioning area",
                );
            }
            // An ID is never 0 and values have no first row. Every other error
            // is handled above.
            Err(error) => {
                error!("key {id}: unexpected {error:?}");
                return text(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
            }
        };
        let message = values.message(chip_id);

        let _turn = self.signing.lock().await;
        let Some(key) = self.keys.get(&id).cloned() else {
            return text(StatusCode::NOT_FOUND, "the key doesn't exist");
        };
        let signature = match sign(key, id, pin, message, peer).await {
            Ok(signature) => signature,
            Err(response) => return *response,
        };

        let line = PrivateLine {
            request: if request.dry_run {
                RequestType::DryRun
            } else {
                RequestType::Live
            },
            chip_id,
            board,
            size: request.size,
            revision: request.revision.clone(),
            manufacturer: request.manufacturer.clone(),
            date: request.date.clone(),
            batch: request.batch.clone(),
            signature,
        };
        if let Err(error) = self.private.add(id, &line).await {
            return unwritable(id, "private", error);
        }
        let outcome = match line.request {
            RequestType::DryRun => "dry run",
            RequestType::Live => match self.public.add(id, &signature).await {
                Ok(Added::New) => "added to the public record",
                Ok(Added::AlreadyThere) => "already in the public record",
                Err(error) => return unwritable(id, "public", error),
            },
        };
        info!(
            "{peer}: key {id} signed {} for {}, {}, {}, {outcome}",
            request.chip_id, request.board, request.manufacturer, request.date
        );
        bytes(signature.to_vec())
    }
}

impl Handler for Server {
    async fn response(
        &self,
        request: Request<Incoming>,
        peer: SocketAddr,
    ) -> Response<Full<Bytes>> {
        self.handle(request, peer).await
    }
}

/// The response when key `id`'s line can't be added to a record. `record` is
/// `public` or `private`.
fn unwritable(id: u16, record: &str, error: record::Error) -> Response<Full<Bytes>> {
    error!("key {id}: the {record} record: {error}");
    text(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("the {record} record can't be written, so the signature isn't returned: {error}"),
    )
}
