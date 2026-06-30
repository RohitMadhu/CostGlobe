mod api;
mod state;

use std::env;

use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::info;

use crate::state::AppState;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            env::var("RUST_LOG")
                .unwrap_or_else(|_| "costco_globe_backend=debug,tower_http=info".to_string()),
        )
        .init();

    let runtime_config = RuntimeConfig::from_env();
    let runtime = runtime_config.build()?;
    info!(
        runtime_profile = %runtime_config.profile,
        worker_threads = runtime_config.worker_threads.unwrap_or(0),
        max_blocking_threads = runtime_config.max_blocking_threads.unwrap_or(0),
        "starting backend runtime"
    );

    runtime.block_on(run_backend())
}

async fn run_backend() -> anyhow::Result<()> {
    let bind_address =
        env::var("COSTCO_GLOBE_BIND").unwrap_or_else(|_| "127.0.0.1:8787".to_string());
    let listener = tokio::net::TcpListener::bind(&bind_address).await?;

    let app = api::router(AppState::bootstrap()?)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());

    info!(address = %bind_address, "Costco Globe backend listening");
    axum::serve(listener, app).await?;
    Ok(())
}

#[derive(Debug, Clone)]
struct RuntimeConfig {
    profile: String,
    worker_threads: Option<usize>,
    max_blocking_threads: Option<usize>,
}

impl RuntimeConfig {
    fn from_env() -> Self {
        let resource_profile = env::var("COSTCO_GLOBE_RESOURCE_PROFILE")
            .unwrap_or_else(|_| "local".to_string())
            .to_ascii_lowercase();
        let default_profile = if matches!(resource_profile.as_str(), "vm" | "tiny" | "tiny-vm") {
            "vm"
        } else {
            "local"
        };
        let profile = env::var("COSTCO_GLOBE_RUNTIME_PROFILE")
            .unwrap_or_else(|_| default_profile.to_string())
            .to_ascii_lowercase();
        let worker_threads = env_usize("COSTCO_GLOBE_TOKIO_WORKER_THREADS");
        let max_blocking_threads = env_usize("COSTCO_GLOBE_TOKIO_MAX_BLOCKING_THREADS")
            .or_else(|| matches!(profile.as_str(), "vm" | "tiny" | "tiny-vm").then_some(2));

        Self {
            profile,
            worker_threads,
            max_blocking_threads,
        }
    }

    fn build(&self) -> anyhow::Result<tokio::runtime::Runtime> {
        if matches!(
            self.profile.as_str(),
            "vm" | "tiny" | "tiny-vm" | "current_thread"
        ) {
            let mut builder = tokio::runtime::Builder::new_current_thread();
            builder.enable_all();
            if let Some(max_blocking_threads) = self.max_blocking_threads {
                builder.max_blocking_threads(max_blocking_threads.max(1));
            }
            Ok(builder.build()?)
        } else {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.enable_all();
            if let Some(worker_threads) = self.worker_threads {
                builder.worker_threads(worker_threads.max(1));
            }
            if let Some(max_blocking_threads) = self.max_blocking_threads {
                builder.max_blocking_threads(max_blocking_threads.max(1));
            }
            Ok(builder.build()?)
        }
    }
}

fn env_usize(name: &str) -> Option<usize> {
    env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}
