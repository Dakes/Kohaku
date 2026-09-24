//! Arbitrary multipart bodies posted to a screenshot-taking report form: never a 5xx,
//! never a panic, and nothing stored without a solved proof of work.
#![no_main]

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use kohaku::cli::Command;
use kohaku::config::Config;
use kohaku::db::migrate::{MIGRATIONS, open_and_prepare};
use kohaku::db::{DataDir, Db};
use kohaku::http::PeerAddr;
use kohaku::routing::build::{Service_, build};
use kohaku::routing::table::table;
use kohaku::routing::{App, AppState};
use libfuzzer_sys::fuzz_target;
use tower::ServiceExt;

const BOUNDARY: &str = "fuzz";

struct World {
    runtime: tokio::runtime::Runtime,
    app: AppState,
    service: Service_,
}

static WORLD: LazyLock<World> = LazyLock::new(|| {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("kohaku-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let data = DataDir::new(&dir);
    let vars: HashMap<&str, OsString> = [
        ("KOHAKU_BASE_URL", "https://kohaku.example.org"),
        ("KOHAKU_TRUSTED_PROXIES", "none"),
        ("KOHAKU_SECRET", "a29oYWt1LXRlc3Qtc2VjcmV0LTMyLWJ5dGVzLWxvbmc="),
        ("KOHAKU_SMTP_FROM", "kohaku@kohaku.example.org"),
        ("KOHAKU_SMTP_HOST", "smtp.kohaku.test"),
        ("KOHAKU_SMTP_PORT", "587"),
        ("KOHAKU_SMTP_TLS", "starttls"),
        ("KOHAKU_SMTP_USERNAME", "kohaku"),
        ("KOHAKU_SMTP_PASSWORD", "fuzz"),
    ]
    .into_iter()
    .map(|(name, value)| (name, OsString::from(value)))
    .collect();
    let Ok(Config::Serve(config)) = Config::load(&Command::Serve, |name| vars.get(name).cloned())
    else {
        panic!("the fuzz configuration is valid");
    };
    let writer = open_and_prepare(&data, &config.secret, MIGRATIONS, 1_800_000_000).unwrap();
    writer
        .execute(
            "INSERT INTO projects (id, slug, name, screenshots_enabled, created_at)
             VALUES (1, 'demo', 'Demo', 1, 1)",
            [],
        )
        .unwrap();
    let db = Arc::new(Db::new(writer, &data.database()).unwrap());
    let app = Arc::new(App::new(&config, db, kohaku::time::Clock::manual()).unwrap());
    let service = build(table(), &app);
    World {
        runtime,
        app,
        service,
    }
});

fuzz_target!(|data: &[u8]| {
    let world = &*WORLD;
    // Refill every rate-limit bucket, so each input reaches the handler.
    world.app.clock.advance(Duration::from_secs(3600));
    let mut request = Request::builder()
        .method("POST")
        .uri("/p/demo/new")
        .header("host", "kohaku.example.org")
        .header("origin", "https://kohaku.example.org")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(data.to_vec()))
        .unwrap();
    request
        .extensions_mut()
        .insert(PeerAddr("203.0.113.5:40000".parse().unwrap()));
    let status = world
        .runtime
        .block_on(world.service.clone().oneshot(request))
        .unwrap()
        .status();
    assert!(!status.is_server_error() || status == 503, "{status}");
    let reports: i64 = world
        .runtime
        .block_on(world.app.db.read(|conn| {
            conn.query_row("SELECT count(*) FROM reports", [], |row| row.get(0))
        }))
        .unwrap();
    assert_eq!(reports, 0);
});
