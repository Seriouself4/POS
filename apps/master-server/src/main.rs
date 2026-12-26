use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use master_server::backup::BackupConfig;
use master_server::routes::{build_router, AppState};
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tracing::{error, info};

fn main() -> anyhow::Result<()> {
    if std::env::args().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "master-server - POS Master Server\n\n\
             USAGE:\n    master-server [--service] [--help|-h]\n\n\
             OPTIONS:\n    --service    Run as Windows Service\n    -h, --help   Print help and exit\n\n\
             ENV:\n    DATABASE_URL, BIND_ADDR, ADMIN_TOKEN, UPDATER_DIR, PUBLIC_BASE_URL,\n    \
             BACKUP_LOCAL_DIR, BACKUP_GDRIVE_DIR, BACKUP_AGE_RECIPIENT, BACKUP_RETENTION_DAYS"
        );
        return Ok(());
    }

    let service_mode = std::env::args().any(|arg| arg == "--service");
    if service_mode {
        run_service_mode()
    } else {
        run_console_mode()
    }
}

fn run_console_mode() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to build tokio runtime")?;

    rt.block_on(async {
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            if let Err(err) = tokio::signal::ctrl_c().await {
                error!("ctrl_c handler error: {err}");
                return;
            }
            info!("shutdown signal received (Ctrl+C)");
            let _ = shutdown_tx.send(());
        });

        run_server(shutdown_rx).await
    })
}

async fn run_server(shutdown_rx: oneshot::Receiver<()>) -> anyhow::Result<()> {
    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres@127.0.0.1:5432/pos_master".to_string());
    let bind_addr: SocketAddr = std::env::var("BIND_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
        .parse()
        .context("invalid BIND_ADDR")?;

    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect(&database_url)
        .await
        .context("failed to connect to PostgreSQL")?;

    pos_core::db::postgres::apply_migrations(&pool)
        .await
        .context("failed to apply PostgreSQL migrations")?;

    if std::env::args().any(|arg|arg=="--bootstrap-admin") {
        if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM cashier_accounts)").fetch_one(&pool).await? {
            println!("Usuario del administrador inicial:");
            let mut name=String::new();
            std::io::stdin().read_line(&mut name)?;
            let password=rpassword::prompt_password("Contraseña (8 caracteres mínimo): ")?;
            anyhow::ensure!(password==rpassword::prompt_password("Confirme la contraseña: ")?,"Las contraseñas no coinciden");
            master_server::routes::accounts::bootstrap(&pool,name.trim().to_owned(),password).await.map_err(|e|anyhow::anyhow!(e.message))?;
        }
        return Ok(());
    }
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--issue-pairing") {
        anyhow::ensure!(args.len()==6 && std::env::var("DATABASE_URL").is_ok(),"Uso: --issue-pairing SUCURSAL SESIÓN BASE CREDENCIALES con DATABASE_URL");
        let secret = master_server::enrollment::issue(&pool,&args[2],&args[3],std::path::Path::new(&args[4]),std::path::Path::new(&args[5])).await?;
        println!("{secret}");
        return Ok(());
    }
    if let Ok(value)=std::env::var("PAIRING_BIND_ADDR"){
        let addr:SocketAddr=value.parse()?;
        anyhow::ensure!(addr.ip().is_loopback(),"PAIRING_BIND_ADDR requires loopback");
        let listener=TcpListener::bind(addr).await?;
        let router=master_server::enrollment::router(pool.clone());
        tokio::spawn(async move {
            if let Err(e)=axum::serve(listener,router).await {error!("enrollment listener stopped: {e}");}
        });
    }
    let mut state = AppState::new(pool);
    if let Ok(admin_token) = std::env::var("ADMIN_TOKEN") {
        state = state.with_admin_token(admin_token);
    }
    if let Ok(updater_dir) = std::env::var("UPDATER_DIR") {
        state = state.with_updater_dir(PathBuf::from(updater_dir));
    }
    if let Ok(public_base) = std::env::var("PUBLIC_BASE_URL") {
        state = state.with_public_base_url(public_base);
    }
    if let (Ok(local_dir), Ok(age_recipient)) = (
        std::env::var("BACKUP_LOCAL_DIR"),
        std::env::var("BACKUP_AGE_RECIPIENT"),
    ) {
        let gdrive_dir = std::env::var("BACKUP_GDRIVE_DIR").ok().map(PathBuf::from);
        let retention_days = std::env::var("BACKUP_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(30);
        state = state.with_backup_config(BackupConfig {
            database_url,
            local_dir: PathBuf::from(local_dir),
            gdrive_dir,
            age_recipient,
            retention_days,
            prefix: "pos_master".to_string(),
        });
    }

    let app = build_router(state);
    let listener = TcpListener::bind(bind_addr).await?;
    info!("master-server listening on {bind_addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        })
        .await?;
    Ok(())
}

#[cfg(not(windows))]
fn run_service_mode() -> anyhow::Result<()> {
    anyhow::bail!("--service mode is only supported on Windows")
}

#[cfg(windows)]
fn run_service_mode() -> anyhow::Result<()> {
    windows_service::run()
}

#[cfg(windows)]
mod windows_service {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Mutex;

    use tokio::sync::oneshot;
    use tracing::{error, info};
    use windows_sys::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
    use windows_sys::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
        SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING,
        SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    };

    const SERVICE_NAME: &str = "PosMasterServer";

    struct ServiceContext {
        status_handle: SERVICE_STATUS_HANDLE,
        shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    }

    // SAFETY: `SERVICE_STATUS_HANDLE` is an opaque Win32 handle valid across
    // threads for the lifetime of the service, and `shutdown_tx` is guarded by a `Mutex`.
    unsafe impl Send for ServiceContext {}

    static SERVICE_CTX: Mutex<Option<Box<ServiceContext>>> = Mutex::new(None);

    fn wide_name() -> Vec<u16> {
        SERVICE_NAME.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn make_status(state: u32, controls_accepted: u32, win32_exit_code: u32, wait_hint: u32) -> SERVICE_STATUS {
        SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls_accepted,
            dwWin32ExitCode: win32_exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint,
        }
    }

    fn set_status(handle: SERVICE_STATUS_HANDLE, status: &SERVICE_STATUS) {
        if !handle.is_null() {
            unsafe {
                let _ = SetServiceStatus(handle, status);
            }
        }
    }

    unsafe extern "system" fn service_ctrl_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut c_void,
        context: *mut c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                if !context.is_null() {
                    let ctx = &*(context as *const ServiceContext);
                    set_status(
                        ctx.status_handle,
                        &make_status(SERVICE_STOP_PENDING, 0, 0, 5000),
                    );
                    if let Ok(mut guard) = ctx.shutdown_tx.lock() {
                        if let Some(tx) = guard.take() {
                            let _ = tx.send(());
                        }
                    }
                }
                NO_ERROR
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR,
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let mut name_utf16 = wide_name();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let mut boxed_ctx = Box::new(ServiceContext {
            status_handle: null_mut(),
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
        });
        let ctx_ptr: *mut ServiceContext = &mut *boxed_ctx;

        let handle = RegisterServiceCtrlHandlerExW(
            name_utf16.as_ptr(),
            Some(service_ctrl_handler),
            ctx_ptr as *const c_void,
        );
        if handle.is_null() {
            return;
        }
        boxed_ctx.status_handle = handle;

        if let Ok(mut slot) = SERVICE_CTX.lock() {
            *slot = Some(boxed_ctx);
        }

        set_status(handle, &make_status(SERVICE_START_PENDING, 0, 0, 5000));

        let exit_code = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => {
                set_status(
                    handle,
                    &make_status(
                        SERVICE_RUNNING,
                        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                        0,
                        0,
                    ),
                );
                info!("Windows SCM service running");
                match rt.block_on(crate::run_server(shutdown_rx)) {
                    Ok(()) => 0,
                    Err(err) => {
                        error!("master-server service failed: {err:#}");
                        1
                    }
                }
            }
            Err(err) => {
                error!("failed to build tokio runtime: {err:#}");
                1
            }
        };

        set_status(handle, &make_status(SERVICE_STOPPED, 0, exit_code, 0));
        if let Ok(mut slot) = SERVICE_CTX.lock() {
            *slot = None;
        }
        let _ = name_utf16.as_mut_ptr();
    }

    pub fn run() -> anyhow::Result<()> {
        let mut name_utf16 = wide_name();
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name_utf16.as_mut_ptr(),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: null_mut(),
                lpServiceProc: None,
            },
        ];

        let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
        if ok == 0 {
            anyhow::bail!(
                "StartServiceCtrlDispatcherW failed with Win32 error {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(())
    }
}
