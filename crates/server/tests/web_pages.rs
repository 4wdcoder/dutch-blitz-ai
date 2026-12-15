use axum::{
    body::to_bytes,
    http::{HeaderMap, Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use tower::ServiceExt;

fn app() -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    build_app(AppState::new(config, GameRegistry::new()))
}

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'";

async fn get(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable")
        .to_vec();
    (status, headers, bytes)
}

fn assert_security_headers(headers: &HeaderMap, content_type: &str) {
    assert_eq!(
        headers.get("content-type").unwrap().to_str().unwrap(),
        content_type
    );
    assert_eq!(
        headers
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        CSP
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .unwrap()
            .to_str()
            .unwrap(),
        "nosniff"
    );
}

#[tokio::test]
async fn monitor_page_returns_html_with_csp() {
    let app = app();
    let (status, headers, body) = get(&app, "/monitor/00000000-0000-0000-0000-000000000000").await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, "text/html; charset=utf-8");
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("<!DOCTYPE html>"));
    assert!(text.contains("/static/style.css"));
    assert!(text.contains("/static/viewer.js"));
}

#[tokio::test]
async fn replay_page_returns_same_viewer_html() {
    let app = app();
    let (status_a, headers_a, a) = get(&app, "/monitor/00000000-0000-0000-0000-000000000000").await;
    let (status_b, headers_b, b) = get(&app, "/replay/demo/0").await;
    assert_eq!(status_a, StatusCode::OK);
    assert_eq!(status_b, StatusCode::OK);
    assert_security_headers(&headers_a, "text/html; charset=utf-8");
    assert_security_headers(&headers_b, "text/html; charset=utf-8");
    assert_eq!(a, b);
}

#[tokio::test]
async fn static_style_css() {
    let app = app();
    let (status, headers, body) = get(&app, "/static/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, "text/css; charset=utf-8");
    assert_eq!(body, dutch_blitz_server::web::APP_CSS.as_bytes());
}

#[tokio::test]
async fn static_viewer_js() {
    let app = app();
    let (status, headers, body) = get(&app, "/static/viewer.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, "application/javascript; charset=utf-8");
    assert_eq!(body, dutch_blitz_server::web::VIEWER_JS.as_bytes());
}

#[tokio::test]
async fn static_browse_js() {
    let app = app();
    let (status, headers, body) = get(&app, "/static/browse.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, "application/javascript; charset=utf-8");
    assert_eq!(body, dutch_blitz_server::web::BROWSE_JS.as_bytes());
}

#[tokio::test]
async fn all_page_routes_have_security_headers() {
    let app = app();
    let cases = [
        (
            "/monitor/00000000-0000-0000-0000-000000000000",
            "text/html; charset=utf-8",
        ),
        ("/replay/demo/0", "text/html; charset=utf-8"),
        ("/replay", "text/html; charset=utf-8"),
        ("/replay/demo", "text/html; charset=utf-8"),
    ];
    for (uri, ct) in cases {
        let (status, headers, _) = get(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_security_headers(&headers, ct);
    }
    let assets = [
        ("/static/style.css", "text/css; charset=utf-8"),
        ("/static/viewer.js", "application/javascript; charset=utf-8"),
        ("/static/browse.js", "application/javascript; charset=utf-8"),
    ];
    for (uri, ct) in assets {
        let (status, headers, _) = get(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_security_headers(&headers, ct);
    }
}

#[tokio::test]
async fn unknown_asset_returns_404_envelope() {
    let app = app();
    let (status, _, body) = get(&app, "/static/unknown.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "route_not_found");
}

#[tokio::test]
async fn invalid_replay_page_ref_returns_400() {
    let app = app();
    let (status, _, body) = get(&app, "/replay/demo/not-a-number").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "invalid_replay_ref");
}

#[tokio::test]
async fn browse_pages_return_html() {
    let app = app();
    for uri in ["/replay", "/replay/demo"] {
        let (status, headers, body) = get(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_security_headers(&headers, "text/html; charset=utf-8");
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("/static/browse.js"));
    }
}

#[tokio::test]
async fn pages_have_required_dom_hooks() {
    let app = app();
    let viewer_uris = [
        "/monitor/00000000-0000-0000-0000-000000000000",
        "/replay/demo/0",
    ];
    for uri in viewer_uris {
        let (_, _, body) = get(&app, uri).await;
        let text = String::from_utf8(body).unwrap();
        for id in [
            "header",
            "header-title",
            "status",
            "activity-list",
            "controls",
            "play-pause",
            "speed-0.5",
            "speed-1",
            "speed-2",
            "restart",
            "scorecard",
            "game-board",
            "dutch-piles",
            "player-panels",
            "activity-panel",
            "layout",
        ] {
            assert!(text.contains(&format!("id=\"{id}\"")), "{uri} missing {id}");
        }
    }
    for uri in ["/replay", "/replay/demo"] {
        let (_, _, body) = get(&app, uri).await;
        let text = String::from_utf8(body).unwrap();
        for id in ["run-list", "game-list"] {
            assert!(text.contains(&format!("id=\"{id}\"")), "{uri} missing {id}");
        }
    }
}

#[tokio::test]
async fn pages_have_no_inline_script_or_style_attrs() {
    let app = app();
    for uri in [
        "/monitor/00000000-0000-0000-0000-000000000000",
        "/replay/demo/0",
        "/replay",
        "/replay/demo",
    ] {
        let (_, _, body) = get(&app, uri).await;
        let text = String::from_utf8(body).unwrap();
        let lower = text.to_lowercase();
        assert!(!lower.contains("style="), "{uri} has style= attribute");
        assert!(!lower.contains("<style"), "{uri} has <style");
        // reject on* event handler attributes
        let mut i = 0;
        while let Some(pos) = lower[i..].find(" on") {
            let start = i + pos + 3;
            let mut j = start;
            while j < lower.len() && lower.as_bytes()[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j > start && j < lower.len() && lower.as_bytes()[j] == b'=' {
                panic!("{uri} has inline event handler attribute");
            }
            i = start;
            if i >= lower.len() {
                break;
            }
        }
        for line in text.lines() {
            if line.contains("<script") {
                assert!(line.contains("src="), "{uri} inline script: {line}");
            }
        }
    }
}

#[tokio::test]
async fn pages_match_embedded_assets() {
    let app = app();
    let (_, _, body) = get(&app, "/monitor/00000000-0000-0000-0000-000000000000").await;
    assert_eq!(body, include_str!("../src/web/viewer.html").as_bytes());
    let (_, _, body) = get(&app, "/replay/demo/0").await;
    assert_eq!(body, include_str!("../src/web/viewer.html").as_bytes());
    let (_, _, body) = get(&app, "/replay").await;
    assert_eq!(body, include_str!("../src/web/browse.html").as_bytes());
    let (_, _, body) = get(&app, "/replay/demo").await;
    assert_eq!(body, include_str!("../src/web/browse.html").as_bytes());
}

#[tokio::test]
async fn viewer_assets_have_graphical_hooks_and_no_leaks() {
    use dutch_blitz_server::web::{APP_CSS, VIEWER_HTML, VIEWER_JS};

    for token in [
        "dutch_piles",
        "post_piles",
        "blitz_count",
        "wood_count",
        "round_ended",
        "round_score",
        "textContent",
        "♂",
        "♀",
        "Shared Blitz Piles",
        "scorecard-name",
        "Wood + Hand",
        "wood_count + hand_count",
        "Total",
    ] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }
    assert!(
        VIEWER_JS.contains("color === \"blue\" || color === \"red\""),
        "viewer.js missing blue/red glyph branch"
    );
    assert!(
        VIEWER_JS.contains("if (color === \"blue\" || color === \"red\") return \"♂\";"),
        "viewer.js missing blue/red glyph return"
    );
    assert!(
        VIEWER_JS.contains("return \"♀\";"),
        "viewer.js missing fallback glyph return"
    );
    assert!(
        VIEWER_JS.contains("p.wood_top"),
        "viewer.js missing wood top render"
    );
    assert!(
        !VIEWER_JS.contains("hand_top"),
        "viewer.js leaked hand_top render"
    );

    for token in [
        ".card.blue",
        ".card.red",
        ".card.yellow",
        ".card.green",
        "#scorecard",
        "#game-board",
        "#player-panels",
        "#controls[hidden]",
        "writing-mode: vertical-rl",
        "text-orientation: mixed",
        ".count",
        "margin-right: 0.35rem",
        "#scorecard, #dutch-piles, .player-panel, #activity-panel",
        ".scorecard-name",
        "#fafafa",
        "box-shadow: 0 1px 3px rgba(0, 0, 0, 0.12)",
    ] {
        assert!(APP_CSS.contains(token), "app.css missing {token}");
    }

    let combined = format!("{VIEWER_HTML}\n{VIEWER_JS}\n{APP_CSS}");
    for forbidden in [
        "innerHTML",
        ".id",
        ".owner",
        "player_token",
        "card_id",
        "hidden:",
    ] {
        assert!(
            !combined.contains(forbidden),
            "viewer assets leaked {forbidden}"
        );
    }
    assert!(
        !contains_card_id_pattern(&combined),
        "viewer assets leaked a card id"
    );
    assert!(!contains_uuid(&combined), "viewer assets leaked a UUID");
}

#[test]
fn viewer_header_and_scorecard_winner_highlights() {
    use dutch_blitz_server::web::{APP_CSS, VIEWER_HTML, VIEWER_JS};

    // Ticket 09: the header and title read exactly "Dutch Blitz Game Monitor".
    assert!(
        VIEWER_HTML.contains("<title>Dutch Blitz Game Monitor</title>"),
        "viewer.html title must be exactly Dutch Blitz Game Monitor"
    );
    assert!(
        VIEWER_HTML.contains("<span id=\"header-title\">Dutch Blitz Game Monitor</span>"),
        "viewer.html header title span must read exactly Dutch Blitz Game Monitor"
    );
    assert!(
        VIEWER_HTML.contains("<header id=\"header\">"),
        "viewer.html header element missing"
    );
    assert!(
        VIEWER_HTML.contains("<a href=\"/monitor/\" class=\"back-link\">Back</a>"),
        "viewer.html header must contain the Back link to /monitor/"
    );
    assert!(
        !VIEWER_HTML.contains("Dutch Blitz Viewer"),
        "viewer.html still has the old title"
    );

    // The old header render path (game id / round / phase / scores) is gone.
    assert!(
        !VIEWER_JS.contains("updateHeader"),
        "viewer.js still renders the dynamic header"
    );
    assert!(
        !VIEWER_JS.contains("view.game_id"),
        "viewer.js header still renders game_id"
    );
    assert!(
        !VIEWER_JS.contains("\" Round \""),
        "viewer.js header still renders the round"
    );

    // Round winners: the blitzer is captured into the completed-round entry
    // (`{scores, blitzer}` — no parallel map, no details fallback) when a
    // round completes (blitz, stall, or the final game-ending round) and
    // applied as the scorecard-winner class to the blitzer's cell only.
    // Full expressions, not bare tokens, pin the gating logic.
    for token in [
        "scorecard-winner",
        "view.blitzer",
        "kind === \"round_ended\"",
        "kind === \"round_stalled\"",
        "kind === \"game_ended\"",
        "blitzer === s.player_id",
        "scores: view.scores.map",
        "blitzer: blitzer",
        "data.view.phase === \"round_over\" || data.view.phase === \"finished\"",
    ] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }
    assert!(
        !VIEWER_JS.contains("roundBlitzer"),
        "viewer.js still uses the parallel roundBlitzer map"
    );
    assert!(
        !VIEWER_JS.contains("details.blitzer"),
        "viewer.js still reads the blitzer from event details"
    );

    // Totals winners: highlighted only once the game is Finished, for every
    // player_id in view.winners (all tied winners).
    for token in [
        "view.phase === \"finished\"",
        "view.winners.indexOf(s.player_id) !== -1",
    ] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }

    // The highlight is a dedicated CSS class (no inline styles), green-ish
    // with readable dark text, shared by round and totals cells.
    assert!(
        APP_CSS.contains(".scorecard-winner { background:"),
        "app.css missing .scorecard-winner background"
    );

    // Pre-acceptance addendum: connected state moves into the header title
    // span (status line cleared); other statuses keep the plain title.
    for token in [
        "var TITLE = \"Dutch Blitz Game Monitor\";",
        "var isConnected = text === \"connected\";",
        "isConnected ? TITLE + \" (Connected)\" : TITLE",
        "statusEl.textContent = isConnected ? \"\" : text",
        "getElementById(\"header-title\")",
    ] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }

    // The scorecard bottom summary (current-round div) is gone, element
    // creation and CSS alike.
    assert!(
        !VIEWER_JS.contains("current-round"),
        "viewer.js still renders the current-round summary"
    );
    assert!(
        !APP_CSS.contains(".current-round"),
        "app.css still styles the current-round summary"
    );

    // Player panels: an <hr class="pile-rule"> immediately before each
    // section label (Post, Blitz, Wood + Hand) — three insertion sites in
    // the shared panel builder used by joined and placeholder panels.
    assert_eq!(
        VIEWER_JS.matches("appendChild(pileRule())").count(),
        3,
        "viewer.js must insert a pile rule before each section label"
    );
    for token in ["createElement(\"hr\")", "\"pile-rule\""] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }
    assert!(
        APP_CSS.contains(".player-panel hr.pile-rule"),
        "app.css missing .player-panel hr.pile-rule"
    );
    // The panel builder guards the score lookup for null placeholder ids.
    assert!(
        VIEWER_JS.contains("p && p.player_id != null ? findScore(view, p.player_id) : null"),
        "viewer.js missing the explicit placeholder score guard"
    );

    // Waiting placeholders: the "waiting" phase only (serde snake_case
    // name from GamePhase) pads panels to four; "ready" never pads — its
    // roster is full at the configured count. The required count is not
    // in PublicGameView, so 4 is the documented standard.
    for token in [
        "view.phase === \"waiting\"",
        "for (var i = view.players.length; i < 4; i++)",
        "Array.isArray(joined.post_piles) && joined.post_piles.length > 0",
        "pileCount = joined.post_piles.length",
        "buildPlayerPanel(view, {",
        "Waiting…",
    ] {
        assert!(VIEWER_JS.contains(token), "viewer.js missing {token}");
    }
    assert!(
        !VIEWER_JS.contains("=== \"ready\""),
        "viewer.js still gates placeholders on the ready phase"
    );

    // Header layout: one contiguous flex rule (Back link upper right).
    assert!(
        APP_CSS.contains("#header { font-weight: bold; margin-bottom: 1rem; display: flex; justify-content: space-between; align-items: baseline; gap: 0.75rem; flex-wrap: wrap; }"),
        "app.css missing the contiguous #header flex rule"
    );
    assert!(APP_CSS.contains(".back-link"), "app.css missing .back-link");
}

fn contains_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for i in 0..=bytes.len() - 36 {
        let slice = &bytes[i..i + 36];
        if slice[8] == b'-' && slice[13] == b'-' && slice[18] == b'-' && slice[23] == b'-' {
            let groups = [0usize, 9, 14, 19, 24];
            let lengths = [8usize, 4, 4, 4, 12];
            let mut ok = true;
            for (g, len) in groups.iter().zip(lengths.iter()) {
                for j in 0..*len {
                    let b = slice[*g + j];
                    let hex = b.is_ascii_hexdigit();
                    if !hex {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            // ensure boundaries are not hex (avoid matching longer hex runs)
            if ok {
                let before_ok = i == 0 || !bytes[i - 1].is_ascii_hexdigit();
                let after_ok = i + 36 == bytes.len() || !bytes[i + 36].is_ascii_hexdigit();
                if before_ok && after_ok {
                    return true;
                }
            }
        }
    }
    false
}

fn contains_card_id_pattern(s: &str) -> bool {
    let bytes = s.as_bytes();
    let colors: [&[u8]; 4] = [b"blue", b"red", b"yellow", b"green"];
    for color in colors {
        let mut search_from = 0;
        while let Some(pos) = find_subslice(bytes, color, search_from) {
            // preceding must be ':' then seat [A-Za-z][0-9]*
            if pos > 0 && bytes[pos - 1] == b':' {
                let mut j = pos as isize - 2;
                while j >= 0 && bytes[j as usize].is_ascii_digit() {
                    j -= 1;
                }
                if j >= 0 && bytes[j as usize].is_ascii_alphabetic() {
                    let boundary_ok = j == 0 || !bytes[(j - 1) as usize].is_ascii_alphanumeric();
                    if boundary_ok {
                        let after = pos + color.len();
                        if after + 1 < bytes.len()
                            && bytes[after] == b':'
                            && bytes[after + 1].is_ascii_digit()
                        {
                            return true;
                        }
                    }
                }
            }
            search_from = pos + color.len();
        }
    }
    false
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}
