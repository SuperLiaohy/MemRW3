//! Loopback-only Streamable HTTP. The transport never owns a probe or an egui context.
#[cfg(test)]
pub(crate) mod tests;
use crate::automation::Controller;
use axum::{
    Router,
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::*,
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::{net::TcpListener, sync::Arc, thread};

struct Handler(Arc<Controller>, Arc<Vec<Tool>>);

fn tools() -> Vec<Tool> {
    #[derive(serde::Deserialize)]
    struct Catalog {
        tools: Vec<Tool>,
    }
    serde_json::from_str::<Catalog>(include_str!("../../docs/mcp/tools.json"))
        .expect("embedded tool contract")
        .tools
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.1.iter().find(|t| t.name == name).cloned()
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.1.as_ref().clone()))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.get_tool(&request.name).is_none() {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        let controller = self.0.clone();
        let is_lookup = request.name == "memrw_result";
        let reply = tokio::task::spawn_blocking(move || {
            controller.call(
                &request.name,
                Value::Object(request.arguments.unwrap_or_default()),
            )
        })
        .await
        .map_err(|_| ErrorData::internal_error("controller stopped", None))?;
        let reply = reply.unwrap_or_else(|code| json!({"error_code":code}));
        if reply.to_string().len() > 256 * 1024 {
            return Ok(CallToolResult::structured_error(
                json!({"error_code":"response_too_large"}),
            )
            .into());
        }
        let terminal_result =
            is_lookup && reply.get("status").is_some() && reply["phase"] != "lookup";
        Ok(if !terminal_result && reply.get("error_code").is_some() {
            CallToolResult::structured_error(reply)
        } else {
            CallToolResult::structured(reply)
        }
        .into())
    }
}

struct Access {
    host: String,
    bearer: String,
    slots: tokio::sync::Semaphore,
}

async fn authorize(
    axum::extract::State(access): axum::extract::State<Arc<Access>>,
    request: Request,
    next: Next,
) -> Result<axum::response::Response, StatusCode> {
    let headers = request.headers();
    if headers
        .get("host")
        .is_none_or(|v| v.as_bytes() != access.host.as_bytes())
        || headers.contains_key("origin")
        || request.uri().query().is_some()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let token_matches = headers.get("authorization").is_some_and(|v| {
        let bytes = v.as_bytes();
        bytes.len() == access.bearer.len()
            && bytes
                .iter()
                .zip(access.bearer.bytes())
                .fold(0u8, |d, (x, y)| d | (x ^ y))
                == 0
    });
    if !token_matches || headers.get_all("authorization").iter().count() != 1 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let _permit = access
        .slots
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    tokio::time::timeout(std::time::Duration::from_secs(12), next.run(request))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)
}

pub struct Server {
    pub port: u16,
    pub token: String,
    pub controller: Arc<Controller>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(port: u16, controller: Arc<Controller>, token: String) -> std::io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let bearer = format!("Bearer {token}");
        let host = format!("127.0.0.1:{port}");
        let (stop, quit) = tokio::sync::oneshot::channel();
        let c = controller.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(12)
            .enable_all()
            .build()?;
        let tools = Arc::new(tools());
        let thread = thread::Builder::new()
            .name("memrw-mcp".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let listener =
                        tokio::net::TcpListener::from_std(listener).expect("bound TCP socket");
                    let config = StreamableHttpServerConfig::default()
                        .with_legacy_session_mode(false)
                        .with_json_response(true)
                        .with_max_request_body_bytes(32768);
                    let service = StreamableHttpService::new(
                        move || Ok(Handler(c.clone(), tools.clone())),
                        Arc::new(LocalSessionManager::default()),
                        config,
                    );
                    let access = Arc::new(Access {
                        host,
                        bearer,
                        slots: tokio::sync::Semaphore::new(8),
                    });
                    let app = Router::new()
                        .route_service("/mcp", service)
                        .layer(middleware::from_fn_with_state(access, authorize));
                    tokio::select! {
                        _ = quit => {},
                        _ = axum::serve(listener, app).into_future() => {}
                    }
                });
                runtime.shutdown_timeout(std::time::Duration::from_secs(1));
            })?;
        Ok(Self {
            controller,
            token,
            port,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn is_stopping(&self) -> bool {
        self.stop.is_none()
    }

    pub fn request_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            self.controller.revoke();
            let _ = stop.send(());
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
