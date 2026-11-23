//! Integration test: two simple bots complete a round against a live server.

use std::process::{Command, Stdio};
use std::time::Duration;

use axum::serve;
use dutch_blitz_protocol::GamePhase;
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use tokio::net::TcpListener;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_simple_bots_complete_a_round() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        std::path::PathBuf::from("logs"),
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
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
            "bot2",
            "--poll-ms",
            "100",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bot2");

    // Wait for both to finish, failing fast on early exit.
    let timeout = Duration::from_secs(60);
    let start = std::time::Instant::now();
    let mut done1 = false;
    let mut done2 = false;
    while !(done1 && done2) {
        if start.elapsed() > timeout {
            let out1 = collect_output(&mut child1);
            let out2 = collect_output(&mut child2);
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
                    let out1 = collect_output(&mut child1);
                    let out2 = collect_output(&mut child2);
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
                    let out1 = collect_output(&mut child1);
                    let out2 = collect_output(&mut child2);
                    let _ = child1.kill();
                    let _ = child1.wait();
                    panic!("bot2 exited non-zero ({status})\n--- bot1 ---\n{out1}\n--- bot2 ---\n{out2}");
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let out1 = collect_output(&mut child1);
    let out2 = collect_output(&mut child2);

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

fn collect_output(child: &mut std::process::Child) -> String {
    use std::io::Read;
    let mut buf = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut buf);
    }
    if let Some(mut stderr) = child.stderr.take() {
        let mut err = String::new();
        let _ = stderr.read_to_string(&mut err);
        if !err.is_empty() {
            buf.push_str("\n--- stderr ---\n");
            buf.push_str(&err);
        }
    }
    buf
}

fn ureq_ok(url: &str) -> bool {
    ureq::get(url)
        .timeout(Duration::from_secs(2))
        .call()
        .map(|r| r.status() == 200)
        .unwrap_or(false)
}
