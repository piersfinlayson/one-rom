// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Fetchers shared by the integration tests.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use onerom_app::LocalFetch;

/// The mock's transport error. It holds a plain message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockErr(pub String);

impl std::fmt::Display for MockErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A `LocalFetch` backed by a fixed map from URLs to bytes.
///
/// A missing URL yields a [`MockErr`] to model a transport failure. Every
/// requested URL is recorded so tests can assert which fetches happened (for
/// example that `plugins.json` is fetched only when a bare name needs it).
pub struct MockFetch {
    responses: HashMap<String, Vec<u8>>,
    requested: Mutex<Vec<String>>,
}

impl MockFetch {
    pub fn new() -> Self {
        Self {
            responses: HashMap::new(),
            requested: Mutex::new(Vec::new()),
        }
    }

    pub fn with(mut self, url: &str, bytes: Vec<u8>) -> Self {
        self.responses.insert(url.to_string(), bytes);
        self
    }

    pub fn requested(&self) -> Vec<String> {
        self.requested.lock().unwrap().clone()
    }

    pub fn was_requested(&self, url: &str) -> bool {
        self.requested().iter().any(|u| u == url)
    }
}

impl LocalFetch for MockFetch {
    type Error = MockErr;

    async fn fetch(&self, source: &str) -> Result<Vec<u8>, Self::Error> {
        self.requested.lock().unwrap().push(source.to_string());
        self.responses
            .get(source)
            .cloned()
            .ok_or_else(|| MockErr(format!("no mock response for {source}")))
    }
}

/// How long [`HttpFetch`] waits before each retry. It gives up after the last.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// A real HTTP-backed fetcher. Only the live canaries use it.
///
/// The canaries check that what the servers hold still parses. A server that's
/// briefly unavailable says nothing about that, so those errors are retried.
/// Any other error, such as a 404 for a file that's moved, fails at once.
pub struct HttpFetch;

impl LocalFetch for HttpFetch {
    type Error = String;

    async fn fetch(&self, source: &str) -> Result<Vec<u8>, Self::Error> {
        // ureq is blocking so run it on a worker thread rather than the async
        // runtime.
        let url = source.to_string();
        tokio::task::spawn_blocking(move || {
            for delay in RETRY_DELAYS {
                match get(&url) {
                    Err(e) if is_transient(&e) => {
                        eprintln!("{url}: {e}, retrying in {delay:?}");
                        std::thread::sleep(delay);
                    }
                    result => return result.map_err(|e| e.to_string()),
                }
            }
            get(&url).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

/// Makes one attempt at downloading `url`.
fn get(url: &str) -> Result<Vec<u8>, ureq::Error> {
    ureq::get(url).call()?.body_mut().read_to_vec()
}

/// Whether the same request could succeed if it's made again shortly.
fn is_transient(error: &ureq::Error) -> bool {
    matches!(
        error,
        ureq::Error::StatusCode(429 | 500..=599)
            | ureq::Error::Io(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
    )
}
