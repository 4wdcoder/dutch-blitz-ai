//! Integration test: two simple bots complete a round against a live server.

use std::process::Command;
use std::time::Duration;

use axum::serve;
use dutch_blitz_protocol::GamePhase;
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use tokio::net::TcpListener;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::zombie_processes)]
async fn two_simple_bots_complete_a_round() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        Some(std::path::PathBuf::from("logs")),
        Some(1234),
        30_000,
        1_000,
        2,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    // Wait for the server to become ready.
    let mut ready = false;
    for _ in 0..50 {
        if ureq_ok(&format!("http://127.0.0.1:{port}/healthz")) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become ready");

    let bin = env!("CARGO_BIN_EXE_bot-simple");
    let server_url = format!("http://127.0.0.1:{port}");

    let out1_path = std::env::temp_dir().join(format!("dbz-bot1a-{}.out", std::process::id()));
    let err1_path = std::env::temp_dir().join(format!("dbz-bot1a-{}.err", std::process::id()));
    let mut child1 = Command::new(bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Alice",
            "--apm",
            "0",
            "--join-id",
            "bot1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(std::fs::File::create(&out1_path).expect("create out1"))
        .stderr(std::fs::File::create(&err1_path).expect("create err1"))
        .spawn()
        .expect("spawn bot1");
    let out2_path = std::env::temp_dir().join(format!("dbz-bot2a-{}.out", std::process::id()));
    let err2_path = std::env::temp_dir().join(format!("dbz-bot2a-{}.err", std::process::id()));
    let mut child2 = Command::new(bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Bob",
            "--apm",
            "0",
            "--join-id",
            "bot2",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(std::fs::File::create(&out2_path).expect("create out2"))
        .stderr(std::fs::File::create(&err2_path).expect("create err2"))
        .spawn()
        .expect("spawn bot2");

    // Wait for both to finish, failing fast on early exit.
    let timeout = Duration::from_secs(60);
    let start = std::time::Instant::now();
    let mut done1 = false;
    let mut done2 = false;
    while !(done1 && done2) {
        if start.elapsed() > timeout {
            let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
            let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
            let _ = child1.kill();
            let _ = child1.wait();
            let _ = child2.kill();
            let _ = child2.wait();
            panic!(
                "bots did not finish within timeout\n--- bot1 ---\n{out1}\n--- bot2 ---\n{out2}"
            );
        }
        if !done1 {
            if let Some(status) = child1.try_wait().unwrap() {
                done1 = true;
                if !status.success() {
                    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child2.kill();
                    let _ = child2.wait();
                    panic!("bot1 exited non-zero ({status})\n--- bot1 ---\n{out1}\n--- bot2 ---\n{out2}");
                }
            }
        }
        if !done2 {
            if let Some(status) = child2.try_wait().unwrap() {
                done2 = true;
                if !status.success() {
                    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child1.kill();
                    let _ = child1.wait();
                    panic!("bot2 exited non-zero ({status})\n--- bot1 ---\n{out1}\n--- bot2 ---\n{out2}");
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();

    let game_id = parse_game_id(&out1)
        .or_else(|| parse_game_id(&out2))
        .expect("game id in bot output");
    let slot = registry.get_slot(game_id).expect("registry slot");
    let view = slot.view();
    assert!(
        view.phase == GamePhase::RoundOver || view.phase == GamePhase::Finished,
        "expected round_over/finished, got {:?}",
        view.phase
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::zombie_processes)]
async fn two_simple_bots_continue_into_a_second_round() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        Some(std::path::PathBuf::from("logs")),
        Some(1234),
        30_000,
        1_000,
        2,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    let mut ready = false;
    for _ in 0..50 {
        if ureq_ok(&format!("http://127.0.0.1:{port}/healthz")) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become ready");

    let bin = env!("CARGO_BIN_EXE_bot-simple");
    let server_url = format!("http://127.0.0.1:{port}");

    let out1_path = std::env::temp_dir().join(format!("dbz-bot1b-{}.out", std::process::id()));
    let err1_path = std::env::temp_dir().join(format!("dbz-bot1b-{}.err", std::process::id()));
    let out2_path = std::env::temp_dir().join(format!("dbz-bot2b-{}.out", std::process::id()));
    let err2_path = std::env::temp_dir().join(format!("dbz-bot2b-{}.err", std::process::id()));

    let mut child1 = Command::new(bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Alice",
            "--apm",
            "0",
            "--join-id",
            "bot1b",
            "--poll-ms",
            "100",
            "--rounds",
            "2",
        ])
        .stdout(std::fs::File::create(&out1_path).expect("create out1"))
        .stderr(std::fs::File::create(&err1_path).expect("create err1"))
        .spawn()
        .expect("spawn bot1");
    let mut child2 = Command::new(bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Bob",
            "--apm",
            "0",
            "--join-id",
            "bot2b",
            "--poll-ms",
            "100",
            "--rounds",
            "2",
        ])
        .stdout(std::fs::File::create(&out2_path).expect("create out2"))
        .stderr(std::fs::File::create(&err2_path).expect("create err2"))
        .spawn()
        .expect("spawn bot2");

    let timeout = Duration::from_secs(120);
    let start = std::time::Instant::now();
    let mut done1 = false;
    let mut done2 = false;
    while !(done1 && done2) {
        if start.elapsed() > timeout {
            let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
            let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
            let _ = child1.kill();
            let _ = child1.wait();
            let _ = child2.kill();
            let _ = child2.wait();
            panic!("bots did not finish within timeout\n--- bot1 ---\n{o1}\n--- bot2 ---\n{o2}");
        }
        if !done1 {
            if let Some(status) = child1.try_wait().unwrap() {
                done1 = true;
                if !status.success() {
                    let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child2.kill();
                    let _ = child2.wait();
                    panic!(
                        "bot1 exited non-zero ({status})\n--- bot1 ---\n{o1}\n--- bot2 ---\n{o2}"
                    );
                }
            }
        }
        if !done2 {
            if let Some(status) = child2.try_wait().unwrap() {
                done2 = true;
                if !status.success() {
                    let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child1.kill();
                    let _ = child1.wait();
                    panic!(
                        "bot2 exited non-zero ({status})\n--- bot1 ---\n{o1}\n--- bot2 ---\n{o2}"
                    );
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();

    let game_id = parse_game_id(&out1)
        .or_else(|| parse_game_id(&out2))
        .expect("game id in bot output");
    let slot = registry.get_slot(game_id).expect("registry slot");
    let view = slot.view();
    assert!(
        view.phase == GamePhase::RoundOver || view.phase == GamePhase::Finished,
        "expected round_over/finished, got {:?}",
        view.phase
    );
    assert!(
        view.round >= 2,
        "expected at least 2 rounds, got {}",
        view.round
    );
    assert!(
        out1.matches("SCORES:").count() >= 2,
        "bot1 SCORES count: {}",
        out1.matches("SCORES:").count()
    );
    assert!(
        out2.matches("SCORES:").count() >= 2,
        "bot2 SCORES count: {}",
        out2.matches("SCORES:").count()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::zombie_processes)]
async fn mid_and_simple_bots_complete_a_round() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        Some(std::path::PathBuf::from("logs")),
        Some(1234),
        30_000,
        1_000,
        2,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    let mut ready = false;
    for _ in 0..50 {
        if ureq_ok(&format!("http://127.0.0.1:{port}/healthz")) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become ready");

    let mid_bin = env!("CARGO_BIN_EXE_bot-mid");
    let simple_bin = env!("CARGO_BIN_EXE_bot-simple");
    let server_url = format!("http://127.0.0.1:{port}");

    let out1_path = std::env::temp_dir().join(format!("dbz-mid-{}.out", std::process::id()));
    let err1_path = std::env::temp_dir().join(format!("dbz-mid-{}.err", std::process::id()));
    let mut child1 = Command::new(mid_bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Mia",
            "--apm",
            "0",
            "--join-id",
            "mid1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(std::fs::File::create(&out1_path).expect("create out1"))
        .stderr(std::fs::File::create(&err1_path).expect("create err1"))
        .spawn()
        .expect("spawn mid bot");
    let out2_path = std::env::temp_dir().join(format!("dbz-simple-{}.out", std::process::id()));
    let err2_path = std::env::temp_dir().join(format!("dbz-simple-{}.err", std::process::id()));
    let mut child2 = Command::new(simple_bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Sam",
            "--apm",
            "0",
            "--join-id",
            "simple1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(std::fs::File::create(&out2_path).expect("create out2"))
        .stderr(std::fs::File::create(&err2_path).expect("create err2"))
        .spawn()
        .expect("spawn simple bot");

    let timeout = Duration::from_secs(60);
    let start = std::time::Instant::now();
    let mut done1 = false;
    let mut done2 = false;
    while !(done1 && done2) {
        if start.elapsed() > timeout {
            let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
            let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
            let _ = child1.kill();
            let _ = child1.wait();
            let _ = child2.kill();
            let _ = child2.wait();
            panic!("bots did not finish within timeout\n--- mid ---\n{o1}\n--- simple ---\n{o2}");
        }
        if !done1 {
            if let Some(status) = child1.try_wait().unwrap() {
                done1 = true;
                if !status.success() {
                    let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child2.kill();
                    let _ = child2.wait();
                    panic!(
                        "mid exited non-zero ({status})\n--- mid ---\n{o1}\n--- simple ---\n{o2}"
                    );
                }
            }
        }
        if !done2 {
            if let Some(status) = child2.try_wait().unwrap() {
                done2 = true;
                if !status.success() {
                    let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child1.kill();
                    let _ = child1.wait();
                    panic!("simple exited non-zero ({status})\n--- mid ---\n{o1}\n--- simple ---\n{o2}");
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();

    let game_id = parse_game_id(&out1)
        .or_else(|| parse_game_id(&out2))
        .expect("game id in bot output");
    let slot = registry.get_slot(game_id).expect("registry slot");
    let view = slot.view();
    assert!(
        view.phase == GamePhase::RoundOver || view.phase == GamePhase::Finished,
        "expected round_over/finished, got {:?}",
        view.phase
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::zombie_processes)]
async fn pointy_and_simple_bots_complete_a_round() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        Some(std::path::PathBuf::from("logs")),
        Some(1234),
        30_000,
        1_000,
        2,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    let mut ready = false;
    for _ in 0..50 {
        if ureq_ok(&format!("http://127.0.0.1:{port}/healthz")) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become ready");

    let pointy_bin = env!("CARGO_BIN_EXE_bot-pointy");
    let simple_bin = env!("CARGO_BIN_EXE_bot-simple");
    let server_url = format!("http://127.0.0.1:{port}");

    let out1_path = std::env::temp_dir().join(format!("dbz-pointy-{}.out", std::process::id()));
    let err1_path = std::env::temp_dir().join(format!("dbz-pointy-{}.err", std::process::id()));
    let mut child1 = Command::new(pointy_bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Pia",
            "--apm",
            "0",
            "--join-id",
            "pointy1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
            "--pointy-threshold",
            "5",
        ])
        .stdout(std::fs::File::create(&out1_path).expect("create out1"))
        .stderr(std::fs::File::create(&err1_path).expect("create err1"))
        .spawn()
        .expect("spawn pointy bot");
    let out2_path = std::env::temp_dir().join(format!("dbz-simple-p-{}.out", std::process::id()));
    let err2_path = std::env::temp_dir().join(format!("dbz-simple-p-{}.err", std::process::id()));
    let mut child2 = Command::new(simple_bin)
        .args([
            "--server",
            &server_url,
            "--name",
            "Sam",
            "--apm",
            "0",
            "--join-id",
            "simple-pointy1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(std::fs::File::create(&out2_path).expect("create out2"))
        .stderr(std::fs::File::create(&err2_path).expect("create err2"))
        .spawn()
        .expect("spawn simple bot");

    let timeout = Duration::from_secs(60);
    let start = std::time::Instant::now();
    let mut done1 = false;
    let mut done2 = false;
    while !(done1 && done2) {
        if start.elapsed() > timeout {
            let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
            let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
            let _ = child1.kill();
            let _ = child1.wait();
            let _ = child2.kill();
            let _ = child2.wait();
            panic!(
                "bots did not finish within timeout\n--- pointy ---\n{o1}\n--- simple ---\n{o2}"
            );
        }
        if !done1 {
            if let Some(status) = child1.try_wait().unwrap() {
                done1 = true;
                if !status.success() {
                    let o1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
                    let _ = child2.kill();
                    let _ = child2.wait();
                    panic!("pointy exited non-zero ({status})\n--- pointy ---\n{o1}");
                }
            }
        }
        if !done2 {
            if let Some(status) = child2.try_wait().unwrap() {
                done2 = true;
                if !status.success() {
                    let o2 = std::fs::read_to_string(&out2_path).unwrap_or_default();
                    let _ = child1.kill();
                    let _ = child1.wait();
                    panic!("simple exited non-zero ({status})\n--- simple ---\n{o2}");
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let out1 = std::fs::read_to_string(&out1_path).unwrap_or_default();
    let out2 = std::fs::read_to_string(&out2_path).unwrap_or_default();

    let game_id = parse_game_id(&out1)
        .or_else(|| parse_game_id(&out2))
        .expect("game id in bot output");
    let slot = registry.get_slot(game_id).expect("registry slot");
    let view = slot.view();
    assert!(
        view.phase == GamePhase::RoundOver || view.phase == GamePhase::Finished,
        "expected round_over/finished, got {:?}",
        view.phase
    );
}

fn parse_game_id(output: &str) -> Option<Uuid> {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("JOINED: game_id=") {
            let id = rest.split_whitespace().next()?;
            if let Ok(uuid) = Uuid::parse_str(id) {
                return Some(uuid);
            }
        }
    }
    None
}

fn ureq_ok(url: &str) -> bool {
    ureq::get(url)
        .timeout(Duration::from_secs(2))
        .call()
        .map(|r| r.status() == 200)
        .unwrap_or(false)
}
