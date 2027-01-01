mod allowlist;
mod app_block;
mod aprs;
mod blacklist;
mod ms_disable;
mod call_restore;
mod carriers;
mod dash_users;
mod config;
mod coverage;
mod control;
mod accounts;
mod dashboard;
mod dashboard_auth;
mod dashboard_ui;
mod group_access;
mod group_release;
mod issi_names;
mod callsign_db;
mod emergency;
mod federation;
mod fedroute;
mod fleet;
mod fleet_bulk;
mod fleet_config;
mod fleet_monitor;
mod fleet_update;
mod fsnet;
mod handover;
mod ha;
mod ha_repl;
mod map_track;
mod link_announce;
mod parrot;
mod dgna_registry;
mod monitor;
mod netlink;
mod visitors;
mod pool_schedule;
mod pools;
mod position;
mod protocol;
mod proxy;
mod roaming_log;
mod routing_api;
mod router;
mod rx_level;
mod self_update;
mod server_notice;
mod server;
mod sip;
mod sms_center;
mod state;
mod status_msg;
mod wap;
mod wap_look;
mod wap_picture;
mod wap_map;
mod wap_weather;
mod store;
mod telemetry;
mod transcode;

use config::Config;
use state::AppState;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "brew_server=info".into()))
        .init();

    let path = std::env::args().nth(1).unwrap_or_else(|| "brew-server.toml".to_owned());
    let config = Config::load(&path)?;
    dashboard::set_server_name(&config.dashboard.servername);
    let (state, aprs_rx) = AppState::new(config, std::path::PathBuf::from(&path));
    let state = Arc::new(state);
    allowlist::log_startup(&state);

    // Watch the config file; when it changes, restart the whole process so the
    // new configuration takes effect from a clean state. Not with HA enabled:
    // a restart of the Active node is a failover, so there changes are only
    // applied when an admin asks for it from the dashboard.
    if state.config.ha.enabled {
        tracing::info!("HA enabled: config file changes are applied from the dashboard only");
    } else {
        tokio::spawn(config_watcher(path.clone()));
    }

    tokio::try_join!(
        ha::run(state.clone()),
        ha_repl::run(state.clone()),
        dashboard::run(state.clone()),
        services(state.clone(), aprs_rx),
    )?;
    Ok(())
}

/// Everything that serves Basestations, terminals, peers and SIP. With HA
/// enabled it starts only once this node is Active (and a node that stops
/// being Active restarts itself, see `ha::run`); without HA, immediately.
async fn services(
    state: Arc<AppState>,
    aprs_rx: tokio::sync::mpsc::UnboundedReceiver<aprs::PositionReport>,
) -> anyhow::Result<()> {
    state.ha.wait_active().await;
    if state.config.ha.enabled {
        ha::wait_ports_free(&state).await;
    }

    if state.config.max_call_duration_seconds > 0 || state.config.call_inactivity_timeout_seconds > 0 {
        tokio::spawn(router::run_call_duration_sweep(state.clone()));
    }

    tokio::spawn(federation::run(state.clone()));
    tokio::spawn(netlink::run(state.clone()));
    tokio::spawn(aprs::run(state.clone(), aprs_rx));
    tokio::spawn(sms_center::run(state.clone()));
    tokio::spawn(monitor::run_retention(state.clone()));
    tokio::spawn(callsign_db::run(state.clone()));
    tokio::spawn(emergency::run(state.clone()));
    tokio::spawn(map_track::run(state.clone()));
    tokio::spawn(coverage::run(state.clone()));
    tokio::spawn(parrot::run(state.clone()));
    tokio::spawn(dgna_registry::run(state.clone()));
    tokio::spawn(server_notice::run(state.clone()));
    tokio::spawn(pools::run_schedule(state.clone()));
    // Fleet Control update runs go on in the background (no browser needed).
    tokio::spawn(fleet::run_updates(state.clone()));
    tokio::spawn(fleet_monitor::run_monitor(state.clone()));

    tokio::try_join!(
        server::run(state.clone()),
        telemetry::run(state.clone()),
        control::run(state.clone()),
        sip::run(state.clone()),
    )?;
    Ok(())
}

/// Set by a settings write whose change is already applied live (the ISSI
/// blacklist or allowlist), so `config_watcher` leaves that one file change alone instead of
/// restarting the process and dropping every call.
pub static CONFIG_WRITE_APPLIED_LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Polls the config file's modification time; on any change, restarts the
/// process by re-executing the same binary with the same arguments. This is a
/// deliberately blunt "drop everything and start again" reload: the OS reclaims
/// all sockets and in-memory state is rebuilt from the freshly parsed config.
async fn config_watcher(path: String) {
    let mtime = |p: &str| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut last_mtime: Option<SystemTime> = mtime(&path);
    let mut ticker = tokio::time::interval(Duration::from_secs(2));

    loop {
        ticker.tick().await;
        let current = mtime(&path);
        if current == last_mtime {
            continue;
        }
        last_mtime = current;
        if CONFIG_WRITE_APPLIED_LIVE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            tracing::info!(config = %path, "configuration written by the dashboard and already applied; not restarting");
            continue;
        }

        // Validate the new file first: a broken edit should not restart into a
        // crash loop. If it doesn't parse, keep running and wait for a fix.
        match Config::load(&path) {
            Ok(_) => {
                tracing::warn!(config = %path, "configuration changed - restarting process");
                restart_process();
            }
            Err(e) => {
                tracing::error!(config = %path, error = %e, "config changed but failed to parse; not restarting");
            }
        }
    }
}

/// Re-executes the current binary with the original arguments, replacing this
/// process. On success this never returns; on failure we log and exit non-zero
/// so a process supervisor (systemd, Docker restart policy) can bring us back.
pub(crate) fn restart_process() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(error = %e, "cannot determine current executable; exiting for supervisor restart");
            std::process::exit(1);
        }
    };
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Give the log line a moment to flush before we replace the image.
    std::thread::sleep(Duration::from_millis(100));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&exe).args(&args).exec();
        // exec only returns on failure.
        tracing::error!(error = %err, "exec restart failed; exiting for supervisor restart");
        std::process::exit(1);
    }
    #[cfg(not(unix))]
    {
        match std::process::Command::new(&exe).args(&args).spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => {
                tracing::error!(error = %e, "spawn restart failed; exiting for supervisor restart");
                std::process::exit(1);
            }
        }
    }
}
