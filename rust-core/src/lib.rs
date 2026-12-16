pub mod agent_runner;
pub mod auth;
pub mod config;
pub mod exthost;
pub mod fs_provider;
pub mod proxy;
pub mod pty;
pub mod server;
pub mod ubuntu;

use crate::{
    agent_runner::AgentRunner,
    auth::AuthManager,
    config::{BootstrapReport, EngineConfig, EnginePathsInput, DEFAULT_BIND_HOST},
    exthost::ExtHostManager,
    fs_provider::{watcher::FsWatcher, FsProvider},
    pty::PtyManager,
    ubuntu::UbuntuManager,
};
use anyhow::{anyhow, Context, Result};
use jni::{
    objects::{JClass, JObject, JString},
    sys::{jboolean, jstring, JNI_FALSE, JNI_TRUE},
    JNIEnv,
};
use once_cell::sync::{Lazy, OnceCell};
use serde::Serialize;
use serde_json::json;
use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{net::TcpListener, runtime::Runtime, sync::watch, task::JoinHandle};
use tracing::{error, info};

static TRACING_INIT: OnceCell<()> = OnceCell::new();
static ENGINE_SLOT: Lazy<RwLock<Option<EngineHandle>>> = Lazy::new(|| RwLock::new(None));
static SHUTDOWN_SIGNAL: Lazy<Mutex<Option<watch::Sender<bool>>>> = Lazy::new(|| Mutex::new(None));

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<EngineConfig>,
    pub auth: Arc<AuthManager>,
    pub agent: Arc<AgentRunner>,
    pub fs: Arc<FsProvider>,
    pub watcher: Arc<FsWatcher>,
    pub pty: Arc<PtyManager>,
    pub exthost: Arc<ExtHostManager>,
    pub ubuntu: Arc<UbuntuManager>,
}

pub struct EngineHandle {
    runtime: Runtime,
    pub state: AppState,
    pub bootstrap: BootstrapReport,
    shutdown_tx: watch::Sender<bool>,
    server_task: JoinHandle<()>,
    proxy_task: JoinHandle<()>,
}

#[derive(Serialize)]
pub struct EngineStartPayload {
    running: bool,
    host: String,
    port: u16,
    token: String,
    bootstrap: BootstrapReport,
}

fn init_tracing() {
    TRACING_INIT.get_or_init(|| {
        use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};
        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("vscore=info,axum=warn,reqwest=warn"));

        #[cfg(target_os = "android")]
        {
            match tracing_android::layer("CodeDroidCore") {
                Ok(android_layer) => {
                    let _ = tracing_subscriber::registry()
                        .with(filter)
                        .with(android_layer)
                        .try_init();
                }
                Err(_) => {
                    let _ = tracing_subscriber::registry()
                        .with(filter)
                        .with(tracing_subscriber::fmt::layer())
                        .try_init();
                }
            }
        }

        #[cfg(not(target_os = "android"))]
        {
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(tracing_subscriber::fmt::layer())
                .try_init();
        }
    });
}

pub fn start_core_engine(paths: EnginePathsInput) -> Result<EngineStartPayload> {
    init_tracing();

    let mut slot = ENGINE_SLOT
        .write()
        .map_err(|_| anyhow!("Engine registry lock poisoned"))?;

    if let Some(existing) = slot.as_ref() {
        return Ok(EngineStartPayload {
            running: true,
            host: existing.state.config.bind_host.clone(),
            port: existing.state.config.bound_port(),
            token: existing.state.config.session_token().to_string(),
            bootstrap: existing.bootstrap.clone(),
        });
    }

    let (config, bootstrap) = EngineConfig::initialize(paths)?;
    let config = Arc::new(config);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("vscore-rt")
        .enable_all()
        .build()
        .context("Failed to create Tokio multi-thread runtime")?;

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let auth = Arc::new(AuthManager::new(Arc::clone(&config))?);
    let agent = Arc::new(AgentRunner::new(Arc::clone(&config), Arc::clone(&auth)));
    let fs_provider = Arc::new(FsProvider::new(Arc::clone(&config)));
    let pty_manager = Arc::new(PtyManager::new(Arc::clone(&config)));
    let exthost_manager = ExtHostManager::new(Arc::clone(&config))?;
    let ubuntu_manager = Arc::new(UbuntuManager::new(Arc::clone(&config)));

    let (port, state, server_task, proxy_task) = runtime.block_on(async {
        let (proxy_port, proxy_task) = proxy::spawn_connect_proxy(
            config.proxy_token().to_string(),
            shutdown_tx.subscribe(),
        )
        .await?;
        config.set_proxy_port(proxy_port)?;

        let watcher = FsWatcher::new(Arc::clone(&config), shutdown_tx.subscribe())?;
        let state = AppState {
            config: Arc::clone(&config),
            auth: Arc::clone(&auth),
            agent,
            fs: fs_provider,
            watcher,
            pty: pty_manager,
            exthost: exthost_manager,
            ubuntu: Arc::clone(&ubuntu_manager),
        };

        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(bind_addr)
            .await
            .context("Failed to bind 127.0.0.1 ephemeral loopback port")?;
        let port = listener.local_addr()?.port();
        config.set_bound_port(port)?;

        auth.spawn_refresh_loop(shutdown_tx.subscribe());
        ubuntu_manager.spawn_auto_bootstrap(shutdown_tx.subscribe());

        let router = server::build_router(&state);
        let server_task = tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = shutdown_rx.wait_for(|flag| *flag).await;
            });
            if let Err(err) = server.await {
                error!("CodeDroid loopback HTTP server exited with error: {err}");
            }
        });

        Ok::<_, anyhow::Error>((port, state, server_task, proxy_task))
    })?;

    info!(
        host = DEFAULT_BIND_HOST,
        port = port,
        proxy_port = config.proxy_port(),
        "CodeDroid Rust core engine started"
    );

    let payload = EngineStartPayload {
        running: true,
        host: config.bind_host.clone(),
        port,
        token: config.session_token().to_string(),
        bootstrap: bootstrap.clone(),
    };

    if let Ok(mut sig) = SHUTDOWN_SIGNAL.lock() {
        *sig = Some(shutdown_tx.clone());
    }

    *slot = Some(EngineHandle {
        runtime,
        state,
        bootstrap,
        shutdown_tx,
        server_task,
        proxy_task,
    });

    Ok(payload)
}

pub fn stop_core_engine() -> bool {
    if let Ok(mut sig) = SHUTDOWN_SIGNAL.lock() {
        if let Some(tx) = sig.take() {
            let _ = tx.send(true);
        }
    }

    let handle = match ENGINE_SLOT.write() {
        Ok(mut slot) => slot.take(),
        Err(_) => return false,
    };

    let Some(handle) = handle else {
        return false;
    };

    let _ = handle.shutdown_tx.send(true);
    handle.state.watcher.clear_all();
    handle.runtime.block_on(async {
        handle.state.agent.cancel_all_runs().await;
        handle.state.pty.close_all().await;
        handle.state.exthost.stop().await;
        let _ = tokio::time::timeout(Duration::from_secs(3), handle.server_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), handle.proxy_task).await;
    });
    handle.runtime.shutdown_timeout(Duration::from_secs(2));
    info!("CodeDroid Rust core engine stopped");
    true
}

fn with_running_engine_async<F, Fut, T>(op: F) -> Result<T>
where
    F: FnOnce(AppState, BootstrapReport) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let slot = ENGINE_SLOT
        .read()
        .map_err(|_| anyhow!("Engine registry lock poisoned"))?;
    let handle = slot
        .as_ref()
        .ok_or_else(|| anyhow!("CodeDroid engine is not running"))?;
    let mut shutdown_rx = handle.shutdown_tx.subscribe();
    let fut = op(handle.state.clone(), handle.bootstrap.clone());
    handle.runtime.block_on(async move {
        tokio::select! {
            res = fut => res,
            _ = shutdown_rx.wait_for(|flag| *flag) => Err(anyhow!("CodeDroid engine is shutting down")),
        }
    })
}

fn read_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>, field: &str) -> Result<String> {
    let java_str = env
        .get_string(value)
        .with_context(|| format!("Failed to read JNI string parameter '{field}'"))?;
    Ok(java_str.into())
}

fn into_jstring_or_throw(env: &mut JNIEnv<'_>, result: Result<Option<String>>) -> jstring {
    match result {
        Ok(Some(text)) => match env.new_string(text) {
            Ok(s) => s.into_raw(),
            Err(err) => {
                let _ = env.throw_new(
                    "java/lang/RuntimeException",
                    format!("Failed to allocate JNI return string: {err}"),
                );
                std::ptr::null_mut()
            }
        },
        Ok(None) => JObject::null().into_raw(),
        Err(err) => {
            let _ = env.throw_new("java/lang/RuntimeException", format!("{err:#}"));
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_startEngine<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    native_lib_dir: JString<'local>,
    prefix_dir: JString<'local>,
    web_root_dir: JString<'local>,
    extensions_dir: JString<'local>,
    default_workspace_dir: JString<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let paths = EnginePathsInput {
            native_lib_dir: PathBuf::from(read_jstring(&mut env, &native_lib_dir, "nativeLibDir")?),
            prefix_dir: PathBuf::from(read_jstring(&mut env, &prefix_dir, "prefixDir")?),
            web_root_dir: PathBuf::from(read_jstring(&mut env, &web_root_dir, "webRootDir")?),
            extensions_dir: PathBuf::from(read_jstring(&mut env, &extensions_dir, "extensionsDir")?),
            default_workspace_dir: PathBuf::from(read_jstring(
                &mut env,
                &default_workspace_dir,
                "defaultWorkspaceDir",
            )?),
        };
        let payload = start_core_engine(paths)?;
        Ok(Some(serde_json::to_string(&payload)?))
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_stopEngine<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jboolean {
    if stop_core_engine() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_getEngineInfo<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let slot = ENGINE_SLOT
            .read()
            .map_err(|_| anyhow!("Engine registry lock poisoned"))?;
        match slot.as_ref() {
            Some(handle) => {
                let (auth_status, exthost_status) = handle.runtime.block_on(async {
                    (
                        handle.state.auth.status(false).await,
                        handle.state.exthost.status().await,
                    )
                });
                let payload = json!({
                    "running": true,
                    "host": handle.state.config.bind_host,
                    "port": handle.state.config.bound_port(),
                    "token": handle.state.config.session_token(),
                    "bootstrap": handle.bootstrap,
                    "auth": auth_status,
                    "exthost": exthost_status
                });
                Ok(Some(serde_json::to_string(&payload)?))
            }
            None => Ok(Some(json!({ "running": false }).to_string())),
        }
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_ensureExtHostStarted<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let status = with_running_engine_async(|state, _| async move {
            state
                .exthost
                .ensure_started()
                .await
                .map_err(anyhow::Error::from)
        })?;
        Ok(Some(serde_json::to_string(&status)?))
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_importCredentials<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    credentials_json: JString<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let raw = read_jstring(&mut env, &credentials_json, "credentialsJson")?;
        let status = with_running_engine_async(|state, _| async move {
            state
                .auth
                .import_credentials_json(&raw)
                .await
                .map_err(anyhow::Error::from)
        })?;
        Ok(Some(serde_json::to_string(&status)?))
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_exportCredentials<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let result = with_running_engine_async(|state, _| async move {
        state
            .auth
            .export_credentials_json()
            .await
            .map_err(anyhow::Error::from)
    });

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_completeAuthCallback<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    callback_url: JString<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let url = read_jstring(&mut env, &callback_url, "callbackUrl")?;
        let status = with_running_engine_async(|state, _| async move {
            state
                .auth
                .complete_callback_url(&url)
                .await
                .map_err(anyhow::Error::from)
        })?;
        Ok(Some(serde_json::to_string(&status)?))
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_getAuthStatus<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let status = with_running_engine_async(|state, _| async move {
            Ok(state.auth.status(false).await)
        })?;
        Ok(Some(serde_json::to_string(&status)?))
    })();

    into_jstring_or_throw(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_codedroid_NativeBridge_logout<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>> {
        let status = with_running_engine_async(|state, _| async move {
            state.agent.cancel_all_runs().await;
            state.auth.logout().await.map_err(anyhow::Error::from)
        })?;
        Ok(Some(serde_json::to_string(&status)?))
    })();

    into_jstring_or_throw(&mut env, result)
}
