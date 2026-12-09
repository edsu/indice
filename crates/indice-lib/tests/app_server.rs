//! Integration test for [`indice_lib::server::serve_on_listeners`], the seam for
//! anything embedding indice that has to know the port first. Unlike the `router`
//! oneshot tests, this exercises the full real-socket path: bind `127.0.0.1:0`,
//! read the OS-assigned port back *before* serving (exactly what the app does to
//! point its window at the right port), then serve over TCP with client-address
//! connect-info wired up.

use std::path::Path;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(FIXTURES).join(name)
}

#[tokio::test]
async fn serve_on_listener_serves_over_a_real_socket_with_range_support() {
    // A home with one indexed collection so both the homepage and the WACZ bytes
    // endpoint have something to serve.
    let tmp = tempfile::TempDir::new().unwrap();
    let coll = "Socket Test";
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, coll).unwrap();
    let id = indice_lib::collections::slugify(coll);
    // This serves over a real socket with forward-auth, which is the server
    // shape, and a server refuses to start without a roster. Empty is enough:
    // the test never signs in, and "nobody may write" is a valid answer.
    std::fs::write(tmp.path().join("users.yaml"), "users: []\n").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let member = manifest.members_of(&id).next().unwrap().id.clone();
    drop(manifest);

    // Bind :0 and read the assigned port back before serving.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let replay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = indice_lib::server::ServerConfig::new(indice_lib::server::Access::proxy(
        "x-forwarded-email",
        "secret-the-test-never-sends",
    ));
    config
        .set_site_url(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    config.replay_origin = Some(indice_lib::server::ReplayOrigin::for_listener(
        replay.local_addr().unwrap(),
    ));

    let home = tmp.path().to_path_buf();
    let server = tokio::spawn(async move {
        indice_lib::server::serve_on_listeners(
            listener,
            replay,
            &home,
            None,
            config,
            indice_lib::server::Providers::default(),
        )
        .await
    });

    let base = format!("http://127.0.0.1:{port}");

    // Homepage renders over the socket. ureq is blocking, so run it off-executor
    // via spawn_blocking; awaiting the handle lets the server task make progress.
    let home_url = format!("{base}/");
    let home_status =
        tokio::task::spawn_blocking(move || ureq::get(&home_url).call().unwrap().status().as_u16())
            .await
            .unwrap();
    assert_eq!(home_status, 200, "homepage should render over the socket");

    // Un-gated health probe for a proxy / orchestrator: 200 + "ok".
    let health_url = format!("{base}/health");
    let (health_status, health_body) = tokio::task::spawn_blocking(move || {
        let mut r = ureq::get(&health_url).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap())
    })
    .await
    .unwrap();
    assert_eq!(health_status, 200, "/health should return 200");
    assert_eq!(health_body.trim(), "ok", "/health body");

    // The WACZ bytes endpoint honors Range (206) — the request shape ReplayWeb.page
    // makes while replaying.
    let files_url = format!("{base}/files/{member}");
    let range_status = tokio::task::spawn_blocking(move || {
        ureq::get(&files_url)
            .header("Range", "bytes=0-15")
            .call()
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(range_status, 206, "bytes endpoint should honor Range");

    server.abort();
}

#[tokio::test]
async fn serving_a_home_without_config_writes_the_starter() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "Starter").unwrap();
    std::fs::write(tmp.path().join("users.yaml"), "users: []\n").unwrap();
    assert!(!tmp.path().join("config.yaml").exists());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let replay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = indice_lib::server::ServerConfig::new(indice_lib::server::Access::proxy(
        "x-forwarded-email",
        "secret-the-test-never-sends",
    ));
    config
        .set_site_url(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    config.replay_origin = Some(indice_lib::server::ReplayOrigin::for_listener(
        replay.local_addr().unwrap(),
    ));
    let home = tmp.path().to_path_buf();
    let server = tokio::spawn(async move {
        indice_lib::server::serve_on_listeners(
            listener,
            replay,
            &home,
            None,
            config,
            indice_lib::server::Providers::default(),
        )
        .await
    });

    // Once the server answers, it has started, and the starter is written.
    let health_url = format!("http://127.0.0.1:{port}/health");
    let status = tokio::task::spawn_blocking(move || {
        ureq::get(&health_url).call().unwrap().status().as_u16()
    })
    .await
    .unwrap();
    assert_eq!(status, 200);
    let text = std::fs::read_to_string(tmp.path().join("config.yaml")).expect("starter written");
    assert!(text.contains("web_archive:"), "{text}");

    server.abort();
}
