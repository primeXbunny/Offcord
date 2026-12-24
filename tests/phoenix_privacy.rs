use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

use offcord::app::state::{AppState, SelectedConversation};
use offcord::config::AppConfig;
use offcord::identity::LocalIdentity;
use offcord::phoenix::PhoenixTheme;
use offcord::storage::{Storage, StoredMessage};
use offcord::ui::render_app;

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn phoenix_hides_all_chat_secrets_and_restores_normal_mode() {
    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let id = LocalIdentity::generate("Farhan".into(), "laptop".into());
    let mut state = AppState::new(cfg, id.clone(), storage.clone());

    let peer_id = uuid::Uuid::new_v4();
    let secret_text = "ULTRA_SECRET_PHOENIX_TEST_MESSAGE_991";
    let msg = StoredMessage {
        msg_id: uuid::Uuid::new_v4(),
        conversation_id: peer_id,
        is_room: false,
        sender_id: peer_id,
        sender_name: "SecretSenderAlice".into(),
        recipient_id: Some(id.installation_id),
        content: secret_text.into(),
        timestamp: chrono::Utc::now(),
        reply_to: None,
        edited: false,
        deleted: false,
        reactions: Vec::new(),
        delivery_status: "received".into(),
    };
    storage.save_message(&msg).unwrap();
    state.select_conversation(SelectedConversation::DirectPeer(peer_id));
    state
        .notifications
        .push("DM", "Secret notification preview", false);

    let backend = TestBackend::new(100, 30);
    let mut term = Terminal::new(backend).unwrap();

    // Normal mode renders Offcord branding & message text.
    term.draw(|f| render_app(f, &state)).unwrap();
    let normal_screen = buffer_text(&term);
    assert!(normal_screen.contains("OFFCORD"));
    assert!(normal_screen.contains(secret_text));

    // Toggle Phoenix via F12.
    let f12 = KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE);
    assert!(state.phoenix.handle_key(&f12));
    state.notifications.set_silent(true);
    assert!(state.phoenix.is_active());
    assert!(state.notifications.latest().is_none());

    // Render all 4 Phoenix themes and verify ZERO leakage of chat data or branding.
    for theme in [
        PhoenixTheme::Monitor,
        PhoenixTheme::FileManager,
        PhoenixTheme::Network,
        PhoenixTheme::Editor,
    ] {
        state.phoenix.set_theme(theme);
        term.draw(|f| render_app(f, &state)).unwrap();
        let screen = buffer_text(&term);
        assert!(
            !screen.contains("OFFCORD"),
            "branding leaked in {:?}",
            theme
        );
        assert!(
            !screen.contains("Offcord"),
            "branding leaked in {:?}",
            theme
        );
        assert!(
            !screen.contains(secret_text),
            "message leaked in {:?}",
            theme
        );
        assert!(
            !screen.contains("SecretSenderAlice"),
            "sender leaked in {:?}",
            theme
        );
        assert!(
            !screen.contains("Secret notification preview"),
            "toast leaked in {:?}",
            theme
        );
    }

    // Toggle back to Normal mode via F12 and verify previous conversation is restored.
    assert!(state.phoenix.handle_key(&f12));
    state.notifications.set_silent(false);
    assert!(!state.phoenix.is_active());
    assert_eq!(state.selected, SelectedConversation::DirectPeer(peer_id));

    term.draw(|f| render_app(f, &state)).unwrap();
    let restored_screen = buffer_text(&term);
    assert!(restored_screen.contains("OFFCORD"));
    assert!(restored_screen.contains(secret_text));
}

#[test]
fn phoenix_renders_cleanly_on_small_terminal_resize() {
    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let id = LocalIdentity::generate("User".into(), "host".into());
    let mut state = AppState::new(cfg, id, storage);
    state.phoenix.enter(Some(PhoenixTheme::Monitor));

    for (w, h) in [(60, 20), (120, 40), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render_app(f, &state)).unwrap();
    }
}

#[test]
fn update_popup_renders_in_normal_mode_and_stays_hidden_in_phoenix() {
    use offcord::app::state::{OverlayView, UpdatePopup, UpdatePopupStatus};

    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let id = LocalIdentity::generate("Bunny".into(), "host".into());
    let mut state = AppState::new(cfg, id, storage);
    state.update_popup = Some(UpdatePopup {
        status: UpdatePopupStatus::Updated,
        title: "OFFCORD UPDATED".into(),
        current_version: "v0.1.1".into(),
        target_version: Some("v0.1.2".into()),
        message: "Upgraded Offcord v0.1.1 → v0.1.2 via pipx.".into(),
        detail: Some("Method: pipx upgrade offcord".into()),
        started_at: std::time::Instant::now(),
        restart_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(3)),
        restart_total: std::time::Duration::from_secs(3),
        rebuilt_path: None,
    });
    state.overlay = OverlayView::Update;

    let backend = TestBackend::new(100, 30);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| render_app(f, &state)).unwrap();
    let normal = buffer_text(&term);
    assert!(normal.contains("OFFCORD UPDATED"));
    assert!(normal.contains("v0.1.1"));
    assert!(normal.contains("v0.1.2"));

    state.phoenix.enter(Some(PhoenixTheme::Monitor));
    term.draw(|f| render_app(f, &state)).unwrap();
    let decoy = buffer_text(&term);
    assert!(!decoy.contains("OFFCORD UPDATED"));
    assert!(!decoy.contains("pipx"));
}

#[test]
fn connect_request_popup_renders_and_stays_hidden_in_phoenix() {
    use offcord::app::state::{IncomingConnectRequest, OverlayView};

    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let id = LocalIdentity::generate("Bunny".into(), "host".into());
    let mut state = AppState::new(cfg, id, storage);
    state
        .incoming_connect_requests
        .push(IncomingConnectRequest {
            request_id: uuid::Uuid::new_v4(),
            from_peer_id: uuid::Uuid::new_v4(),
            from_username: "Jk".into(),
            from_fingerprint: "ABCD-1234".into(),
            message: Some("Hey want to chat?".into()),
            received_at: chrono::Utc::now(),
        });
    state.overlay = OverlayView::ConnectRequest;

    let backend = TestBackend::new(100, 30);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| render_app(f, &state)).unwrap();
    let normal = buffer_text(&term);
    assert!(normal.contains("CONNECTION REQUEST"));
    assert!(normal.contains("@Jk"));
    assert!(normal.contains("Accept"));
    assert!(normal.contains("Decline"));

    state.phoenix.enter(Some(PhoenixTheme::Monitor));
    term.draw(|f| render_app(f, &state)).unwrap();
    let decoy = buffer_text(&term);
    assert!(!decoy.contains("CONNECTION REQUEST"));
    assert!(!decoy.contains("@Jk"));
}

#[test]
fn clickable_sidebar_and_slash_menu_work_and_hide_in_phoenix() {
    use offcord::rooms::GLOBAL_ROOM_ID;
    use offcord::ui::normal::{hit_test, ClickTarget};
    use ratatui::layout::Rect;

    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let id = LocalIdentity::generate("Bunny".into(), "host".into());
    let mut state = AppState::new(cfg, id, storage);
    let area = Rect::new(0, 0, 120, 36);

    // Sidebar starts at y=1 (below 1-row header), inner content starts at y=2:
    // y=2: WORKSPACE, y=3: • status, y=4: blank, y=5: CHANNELS, y=6: # global, y=7: + Create Room
    assert_eq!(
        hit_test(area, &state, 5, 3),
        Some(ClickTarget::SelectConversation(
            SelectedConversation::SystemLog
        ))
    );
    assert_eq!(
        hit_test(area, &state, 5, 6),
        Some(ClickTarget::SelectConversation(SelectedConversation::Room(
            GLOBAL_ROOM_ID
        )))
    );
    assert_eq!(hit_test(area, &state, 5, 7), Some(ClickTarget::CreateRoom));

    // Typing `/` opens the autocomplete menu.
    state.input = "/".into();
    state.cursor_pos = 1;
    let backend = TestBackend::new(120, 36);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| render_app(f, &state)).unwrap();
    let normal = buffer_text(&term);
    assert!(normal.contains("COMMANDS"));
    assert!(normal.contains("/connect"));
    assert!(normal.contains("+ Create Room"));

    // Phoenix Mode hides both sidebar & `/` popup completely.
    state.phoenix.enter(Some(PhoenixTheme::Monitor));
    term.draw(|f| render_app(f, &state)).unwrap();
    let decoy = buffer_text(&term);
    assert!(!decoy.contains("COMMANDS"));
    assert!(!decoy.contains("Create Room"));
}
