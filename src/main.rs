use std::io::IsTerminal;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use pixel_maze_backend::config::{Config, FarmConfig, LlmMode, PostConfig};
use pixel_maze_backend::engine::FarmModule;
use pixel_maze_backend::farm::prompt::FarmSpec;
use pixel_maze_backend::llm::{ChatModel, HttpLlm, LabelModel, LlmClient, MockLlm};
use pixel_maze_backend::post::prompt::PostSpec;
use pixel_maze_backend::post::text::Blocklist;
use pixel_maze_backend::post::{Post, random};
use pixel_maze_backend::state::{self, App, Prompts};
use pixel_maze_backend::store::Store;
use pixel_maze_backend::{http, store};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    init_tracing();

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Config error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let prompts = match Prompts::load(&config.prompt_dir) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Prompt error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let farm = match farm_module(&config.farm) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Farm error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let post = match post_module(&config.post) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Post error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let boot = chrono::Utc::now();
    let (store, writer) =
        match Store::connect(&config.mongodb_uri, &config.mongodb_db_name, config.data_ttl_days, boot).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("MongoDB error: {}", store::mongo::short(&e));
                return ExitCode::FAILURE;
            }
        };

    let llm: Arc<dyn LlmClient> = match config.llm_mode {
        LlmMode::Http => match HttpLlm::new(&config.llm_base_url, config.llm_timeout, config.llm_api_key.as_deref()) {
            Ok(llm) => Arc::new(llm),
            Err(e) => {
                eprintln!("configuration error: {e}");
                return ExitCode::FAILURE;
            }
        },
        LlmMode::Mock => Arc::new(MockLlm::new(config.mock_delay, config.mock_error_rate)),
    };

    let listener = match tokio::net::TcpListener::bind(config.bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Cannot bind {}: {e}", config.bind_addr);
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(
        addr = %config.bind_addr,
        mode = config.llm_mode.as_str(),
        level = config.maze_level.as_str(),
        difficulty = config.maze_difficulty.as_str(),
        guard = ?config.maze_guard,
        farm = if config.farm.enabled { config.farm.mode.as_str() } else { "off" },
        farm_llm_mode = config.farm.llm_mode.as_str(),
        post = if config.post.enabled { "on" } else { "off" },
        post_llm_mode = config.post.llm_mode.as_str(),
        "maze-api listening"
    );

    let app = App::new(config, prompts, llm, store, farm, post);
    state::spawn_background(&app);

    let (stop_tx, mut stop_rx) = watch::channel(false);
    let server = axum::serve(listener, http::router(app.clone()).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = stop_rx.wait_for(|stop| *stop).await;
        });
    let mut server = tokio::spawn(server.into_future());

    tokio::select! {
        _ = shutdown_signal() => {}
        res = &mut server => {
            tracing::error!(?res, "server stopped unexpectedly");
            return ExitCode::FAILURE;
        }
    }

    // Whole shutdown within 10 seconds.
    tracing::info!("shutting down");
    let _ = stop_tx.send(true);
    let graceful = async {
        state::shutdown(&app).await;
        let _ = (&mut server).await;
    };
    if tokio::time::timeout(Duration::from_secs(10), graceful).await.is_err() {
        tracing::warn!("shutdown took longer than 10 s, exiting anyway");
    }
    drop(app);
    let _ = tokio::time::timeout(Duration::from_millis(500), writer).await;
    ExitCode::SUCCESS
}

/// `None` when the farm is switched off.
fn farm_module(config: &FarmConfig) -> Result<Option<FarmModule>, String> {
    if !config.enabled {
        return Ok(None);
    }
    let spec = FarmSpec::load(&config.spec_path)?;
    let llm: Option<Arc<dyn ChatModel>> = match config.llm_mode {
        LlmMode::Http => Some(Arc::new(HttpLlm::new(&config.llm_base_url, config.llm_timeout, None)?)),
        LlmMode::Mock => None,
    };
    Ok(Some(FarmModule::new(config, spec, llm)))
}

/// `None` when the post is switched off.
fn post_module(config: &PostConfig) -> Result<Option<Arc<Post>>, String> {
    if !config.enabled {
        return Ok(None);
    }
    let spec = PostSpec::load(&config.spec_path)?;
    let messages = random::load(&config.random_path)?;
    let blocklist = match &config.blocklist_path {
        Some(path) => Blocklist::load(path)?,
        None => Blocklist::default(),
    };
    let llm: Option<Arc<dyn LabelModel>> = match config.llm_mode {
        LlmMode::Http => {
            Some(Arc::new(HttpLlm::new(&config.llm_base_url, config.llm_timeout, config.llm_api_key.as_deref())?))
        }
        LlmMode::Mock => None,
    };
    Ok(Some(Post::new(config.clone(), spec, messages, blocklist, llm)))
}

/// JSON logs in production; readable logs in a terminal.
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if std::io::stdout().is_terminal() {
        builder.init();
    } else {
        builder.json().flatten_event(true).with_current_span(true).init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}
