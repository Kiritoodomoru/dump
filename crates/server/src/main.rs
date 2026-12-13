use dump_crypto::generate_redeem_code;
use dump_protocol::CodeType;
use dump_server::{build_router, db::Database, state::AppState};
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let db_path = env::var("DUMP_DB").unwrap_or_else(|_| "dump_server.db".to_string());
    let env_pepper = env::var("DUMP_PEPPER").ok();
    let db = Database::open(&db_path, env_pepper).expect("failed to open SQLite database");

    let args: Vec<String> = env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("mint-root") {
        let code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&code, CodeType::Root, None, CodeType::Root.default_ttl_secs())
            .expect("failed to mint root code");
        println!("Minted new ROOT redeem code (valid 7 days, single-use):");
        println!("  {}", code);
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("logs") {
        let limit = args
            .get(2)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 500);
        let logs = db
            .list_client_error_logs(limit, None)
            .expect("failed to query client error logs");
        if logs.is_empty() {
            println!("No client error logs recorded yet.");
            return;
        }
        for entry in logs {
            let ts = chrono::DateTime::from_timestamp_millis(entry.received_at_ms)
                .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                .unwrap_or_else(|| entry.received_at_ms.to_string());
            let who = match (&entry.callsign, &entry.device_label) {
                (Some(c), Some(d)) => format!("{} ({})", c, d),
                (Some(c), None) => c.clone(),
                _ => "unauthenticated".to_string(),
            };
            println!(
                "#{} [{}] [{}] [{} v{}] [{}] {}: {}",
                entry.id,
                ts,
                entry.level.to_uppercase(),
                entry.platform,
                entry.app_version,
                entry.source,
                who,
                entry.message
            );
            if let Some(os) = entry.os_info {
                println!("   os: {}", os);
            }
            if let Some(ctx) = entry.context {
                println!("   context: {}", ctx);
            }
            if let Some(stack) = entry.stack {
                println!("   stack:\n{}", stack);
            }
        }
        return;
    }

    if !db.has_any_users_or_active_root().unwrap_or(true) {
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(
            &root_code,
            CodeType::Root,
            None,
            CodeType::Root.default_ttl_secs(),
        )
        .expect("failed to mint bootstrap root code");
        println!("================================================================");
        println!("  DUMP RELAY — FIRST-BOOT BOOTSTRAP REDEEM CODE (SINGLE-USE)");
        println!("  CODE: {}", root_code);
        println!("  Use this code in Dump client to activate your first account.");
        println!("================================================================");
    }

    let updates_dir = env::var("DUMP_UPDATES_DIR").unwrap_or_else(|_| "updates".to_string());
    let _ = std::fs::create_dir_all(&updates_dir);

    let bind_addr: SocketAddr = env::var("DUMP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()
        .expect("invalid DUMP_BIND address");

    let state = AppState::with_updates_dir(db, PathBuf::from(updates_dir));
    let watcher_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
        interval.tick().await;
        loop {
            interval.tick().await;
            watcher_state.check_and_broadcast_updates();
        }
    });
    let app = build_router(state);

    info!("Dump relay server listening on http://{}", bind_addr);
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app)
        .await
        .expect("server exited with error");
}
