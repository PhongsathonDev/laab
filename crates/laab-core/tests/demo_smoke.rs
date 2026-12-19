//! End-to-end headless smoke test for `LaabService` in demo mode.

use laab_core::events::CoreEvent;
use laab_core::model::SearchKind;
use laab_core::service::LaabService;

#[tokio::test]
async fn demo_smoke_end_to_end() {
    let service = LaabService::new(true).expect("create demo LaabService");
    let mut events = service.subscribe_events();

    service.boot().await.expect("boot demo service");

    let session = service.session();
    assert_eq!(session.state, "demo");
    assert_eq!(
        session.profile.as_ref().map(|p| p.display_name.as_str()),
        Some("Nara")
    );

    // Expect the boot Session event.
    let boot_event = events.try_recv().expect("expected Session event on boot");
    assert!(matches!(boot_event, CoreEvent::Session(s) if s.state == "demo"));

    // 1. Demo chat list is populated.
    let chat_list = service.list_chats().expect("list demo chats");
    assert!(
        !chat_list.chats.is_empty(),
        "expected at least one demo chat"
    );
    let first_chat = &chat_list.chats[0];
    let chat_id = first_chat.id.clone();

    // 2. First chat already has demo messages.
    let before = service
        .list_messages(&chat_id, None)
        .expect("list messages before send");
    assert!(
        !before.is_empty(),
        "expected existing demo messages in chat {chat_id}"
    );

    // 3. Send a mixed Thai + English message and confirm count increases and event fires.
    let body = "สวัสดีจาก Windows Native Rust SmokeTest98765";
    let sent = service
        .send_text(&chat_id, body, vec![], None, None, false)
        .await
        .expect("send demo text message");
    assert_eq!(sent.chat_id, chat_id);
    assert_eq!(sent.text, body);
    assert!(sent.mine);

    let after = service
        .list_messages(&chat_id, None)
        .expect("list messages after send");
    assert_eq!(
        after.len(),
        before.len() + 1,
        "expected message count to grow by 1"
    );

    let mut saw_messages_changed = false;
    while let Ok(ev) = events.try_recv() {
        if let CoreEvent::MessagesChanged { chat_id: cid } = ev
            && cid == chat_id
        {
            saw_messages_changed = true;
            break;
        }
    }
    assert!(
        saw_messages_changed,
        "expected CoreEvent::MessagesChanged for {chat_id}"
    );

    // 4. FTS5 search finds the message we just sent (Thai + English).
    let hits = service
        .search("SmokeTest98765", &[SearchKind::Message])
        .expect("search FTS5");
    assert!(
        hits.iter()
            .any(|h| h.chat_id == chat_id && h.message_id.as_deref() == Some(sent.id.as_str())),
        "expected FTS5 search hits to include sent message, got: {hits:?}"
    );

    let in_chat_hits = service
        .search_in_chat(&chat_id, "สวัสดีจาก")
        .expect("search_in_chat FTS5");
    assert!(
        in_chat_hits
            .iter()
            .any(|h| h.message_id.as_deref() == Some(sent.id.as_str())),
        "expected search_in_chat to find Thai query, got: {in_chat_hits:?}"
    );
}
