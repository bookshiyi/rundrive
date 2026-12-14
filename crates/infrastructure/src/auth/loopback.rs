use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rundrive_domain::AppError;
use tiny_http::{Header, Response, Server};

/// Query parameters delivered by Microsoft to the loopback redirect URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackCallback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// One-shot loopback HTTP listener bound to `127.0.0.1`.
///
/// The listener only accepts the callback request and always binds to the
/// IPv4 loopback interface. The redirect uses the `localhost` host with an
/// ephemeral port and the `/callback` path. The app registration must contain
/// `http://localhost/callback`: Entra ignores the port for `localhost` desktop
/// redirect URIs but matches the path exactly.
///
/// Limitation: because the listener is IPv4-only, a browser that resolves
/// `localhost` to `::1` first and does not fall back to `127.0.0.1` cannot
/// reach it. Dual-stack binding is deliberately out of scope for the MVP; see
/// `docs/VERIFICATION.md`.
pub struct LoopbackServer {
    redirect_uri: String,
    receiver: tokio::sync::oneshot::Receiver<Result<LoopbackCallback, AppError>>,
    server: Arc<Server>,
    cancelled: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LoopbackServer {
    pub fn start() -> Result<Self, AppError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(io_error)?;
        let port = listener.local_addr().map_err(io_error)?.port();
        let server = Arc::new(
            Server::from_listener(listener, None)
                .map_err(|error| io_error(std::io::Error::other(error.to_string())))?,
        );
        let redirect_uri = format!("http://localhost:{port}/callback");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let cancelled = Arc::new(AtomicBool::new(false));

        let thread = {
            let server = server.clone();
            let cancelled = cancelled.clone();
            std::thread::Builder::new()
                .name("rundrive-oauth-loopback".to_string())
                .spawn(move || {
                    let result = serve_once(&server, &cancelled);
                    let _ = sender.send(result);
                })
                .map_err(io_error)?
        };

        Ok(Self {
            redirect_uri,
            receiver,
            server,
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub async fn wait(mut self, timeout: Duration) -> Result<LoopbackCallback, AppError> {
        match tokio::time::timeout(timeout, &mut self.receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(AppError::Other(
                "sign-in callback channel closed unexpectedly".to_string(),
            )),
            Err(_) => Err(AppError::Other(
                "timed out waiting for the browser sign-in callback".to_string(),
            )),
        }
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_once(server: &Server, cancelled: &AtomicBool) -> Result<LoopbackCallback, AppError> {
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(AppError::Cancelled);
        }
        match server.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(request)) => {
                let path = match callback_path(request.url()) {
                    Ok(path) => path,
                    Err(error) => {
                        let _ = request.respond(Response::empty(400));
                        return Err(error);
                    }
                };
                if path != "/callback" {
                    // Browsers request `/favicon.ico` and other paths on the
                    // loopback origin before (or instead of) the callback.
                    // Answer them and keep waiting; only `/callback` finishes
                    // sign-in.
                    let _ = request.respond(Response::empty(404));
                    continue;
                }
                let parsed = parse_callback(request.url());
                let body = match &parsed {
                    Ok(callback) if callback.error.is_some() => {
                        "<h1>RunDrive sign-in was not completed.</h1><p>You can close this window.</p>"
                    }
                    Ok(_) => "<h1>RunDrive sign-in complete.</h1><p>You can close this window.</p>",
                    Err(_) => {
                        "<h1>RunDrive could not read the sign-in response.</h1><p>You can close this window.</p>"
                    }
                };
                let header = Header::from_bytes("Content-Type", "text/html; charset=utf-8")
                    .expect("static header is valid");
                let _ = request.respond(Response::from_string(body).with_header(header));
                return parsed;
            }
            Ok(None) => continue,
            Err(error) => return Err(io_error(error)),
        }
    }
}

fn callback_path(url: &str) -> Result<String, AppError> {
    let parsed = url::Url::parse(&format!("http://localhost{url}"))
        .map_err(|error| AppError::Protocol(format!("invalid callback URL: {error}")))?;
    Ok(parsed.path().to_string())
}

fn parse_callback(url: &str) -> Result<LoopbackCallback, AppError> {
    let parsed = url::Url::parse(&format!("http://localhost{url}"))
        .map_err(|error| AppError::Protocol(format!("invalid callback URL: {error}")))?;
    if parsed.path() != "/callback" {
        return Err(AppError::Protocol(
            "unexpected OAuth callback path".to_string(),
        ));
    }
    let mut callback = LoopbackCallback {
        code: None,
        state: None,
        error: None,
        error_description: None,
    };
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "code" => callback.code = Some(value.into_owned()),
            "state" => callback.state = Some(value.into_owned()),
            "error" => callback.error = Some(value.into_owned()),
            "error_description" => callback.error_description = Some(value.into_owned()),
            _ => {}
        }
    }
    Ok(callback)
}

fn io_error(error: std::io::Error) -> AppError {
    AppError::Io(error.to_string())
}
