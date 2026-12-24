use std::fs;
use std::time::Duration;

use chrono::Utc;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use offcord::config::NetworkConfig;
use offcord::identity::PeerTrust;
use offcord::messaging::{open_direct_message, seal_direct_message};
use offcord::network::{NetworkCommand, NetworkEvent, NetworkManager};
use offcord::protocol::{AckStatus, Packet};
use offcord::rooms::{open_global_message, seal_global_message, GLOBAL_ROOM_ID};
use offcord::storage::Storage;
use offcord::transfer::{TransferManager, TransferState};

#[tokio::test]
async fn two_real_tls_peers_authenticate_message_and_transfer_file() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();

    let st_a = Storage::open(&dir_a.path().join("a.db"), true, None).unwrap();
    let st_b = Storage::open(&dir_b.path().join("b.db"), true, None).unwrap();

    let id_a = st_a.load_or_create_identity("Farhan", "host-a").unwrap();
    let id_b = st_b.load_or_create_identity("Alex", "host-b").unwrap();

    let cancel = CancellationToken::new();
    let (ev_tx_a, mut ev_rx_a) = mpsc::channel(128);
    let (ev_tx_b, mut ev_rx_b) = mpsc::channel(128);

    let net_cfg = NetworkConfig {
        tcp_port: 0,
        no_discovery: true,
        ..NetworkConfig::default()
    };

    let mgr_a = NetworkManager::start(
        id_a.clone(),
        net_cfg.clone(),
        st_a.clone(),
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_a,
        cancel.clone(),
    )
    .await
    .unwrap();

    let mgr_b = NetworkManager::start(
        id_b.clone(),
        net_cfg,
        st_b.clone(),
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_b,
        cancel.clone(),
    )
    .await
    .unwrap();

    let port_b = mgr_b.local_addr.port();
    let dial_addr = format!("127.0.0.1:{port_b}").parse().unwrap();
    mgr_a.connect(dial_addr).await.unwrap();

    // Wait for both sides to complete TLS + mutual Ed25519 challenge-response handshake
    // and be auto-approved immediately (no /approve required).
    let mut a_connected = false;
    let mut b_connected = false;

    timeout(Duration::from_secs(10), async {
        while !(a_connected && b_connected) {
            tokio::select! {
                Some(ev) = ev_rx_a.recv() => match ev {
                    NetworkEvent::PeerConnected(info) => {
                        assert_eq!(info.identity.installation_id, id_b.installation_id);
                        assert!(info.encrypted_tls);
                        assert_eq!(info.trust, PeerTrust::Approved);
                        a_connected = true;
                    }
                    NetworkEvent::PeerError { target, error } => panic!("A connect error to {target}: {error}"),
                    _ => {}
                },
                Some(ev) = ev_rx_b.recv() => match ev {
                    NetworkEvent::PeerConnected(info) => {
                        assert_eq!(info.identity.installation_id, id_a.installation_id);
                        assert!(info.encrypted_tls);
                        assert_eq!(info.trust, PeerTrust::Approved);
                        b_connected = true;
                    }
                    _ => {}
                },
            }
        }
    })
    .await
    .expect("timed out waiting for mutual TLS+Ed25519 handshake");

    // Exchange an E2EE #global message immediately without any approval or room join.
    let global_msg_id = Uuid::new_v4();
    let global_now = Utc::now();
    let global_pkt = seal_global_message(
        &id_a,
        &id_b.to_public(),
        global_msg_id,
        "Hello everyone in #global!",
        global_now,
        None,
        false,
    )
    .unwrap();
    mgr_a
        .send_packet(id_b.installation_id, global_pkt)
        .await
        .unwrap();

    let mut global_ok = false;
    timeout(Duration::from_secs(5), async {
        while !global_ok {
            if let Some(NetworkEvent::PacketReceived { from, packet }) = ev_rx_b.recv().await {
                if let Packet::RoomMessage {
                    room_id,
                    msg_id: mid,
                    sender_id,
                    key_epoch,
                    timestamp,
                    ciphertext_b64,
                    nonce,
                    signature,
                    anonymous,
                    ..
                } = packet
                {
                    assert_eq!(from, id_a.installation_id);
                    assert_eq!(room_id, GLOBAL_ROOM_ID);
                    let content = open_global_message(
                        &id_b,
                        &id_a.to_public(),
                        mid,
                        sender_id,
                        key_epoch,
                        timestamp,
                        &ciphertext_b64,
                        &nonce,
                        &signature,
                        anonymous,
                    )
                    .unwrap();
                    assert_eq!(content, "Hello everyone in #global!");
                    global_ok = true;
                }
            }
        }
    })
    .await
    .expect("timed out receiving E2EE #global message");

    // Exchange an E2EE direct message and delivery acknowledgement.
    let msg_id = Uuid::new_v4();
    let now = Utc::now();
    let pkt = seal_direct_message(
        &id_a,
        &id_b.to_public(),
        msg_id,
        "Hello over offline loopback TLS+E2EE!",
        now,
        None,
        false,
    )
    .unwrap();
    mgr_a.send_packet(id_b.installation_id, pkt).await.unwrap();

    let mut received_ok = false;
    timeout(Duration::from_secs(5), async {
        while !received_ok {
            if let Some(NetworkEvent::PacketReceived { from, packet }) = ev_rx_b.recv().await {
                if let Packet::DirectMessage {
                    msg_id: mid,
                    timestamp,
                    reply_to,
                    ciphertext_b64,
                    nonce,
                    signature,
                    anonymous,
                } = packet
                {
                    assert_eq!(from, id_a.installation_id);
                    let opened = open_direct_message(
                        &id_b,
                        &id_a.to_public(),
                        mid,
                        timestamp,
                        reply_to,
                        &ciphertext_b64,
                        &nonce,
                        &signature,
                        anonymous,
                    )
                    .unwrap();
                    assert_eq!(opened.content, "Hello over offline loopback TLS+E2EE!");
                    st_b.save_message(&opened).unwrap();
                    mgr_b
                        .send_packet(
                            id_a.installation_id,
                            Packet::MessageAck {
                                msg_id: mid,
                                status: AckStatus::Delivered,
                                timestamp: Utc::now(),
                            },
                        )
                        .await
                        .unwrap();
                    received_ok = true;
                }
            }
        }
    })
    .await
    .expect("timed out receiving E2EE DM");

    let mut ack_ok = false;
    timeout(Duration::from_secs(5), async {
        while !ack_ok {
            if let Some(NetworkEvent::PacketReceived { packet, .. }) = ev_rx_a.recv().await {
                if matches!(packet, Packet::MessageAck { msg_id: m, status: AckStatus::Delivered, .. } if m == msg_id) {
                    ack_ok = true;
                }
            }
        }
    })
    .await
    .expect("timed out receiving delivery ACK");

    // Verify real chunked file transfer over the live encrypted TCP connection.
    let src_file = dir_a.path().join("offcord-drop-test.bin");
    let expected_bytes: Vec<u8> = (0..180_000).map(|i| ((i * 31) % 256) as u8).collect();
    fs::write(&src_file, &expected_bytes).unwrap();

    let mut tx_mgr = TransferManager::new(dir_a.path().to_path_buf(), 50 * 1024 * 1024, 32 * 1024);
    let mut rx_mgr =
        TransferManager::new(dir_b.path().join("downloads"), 50 * 1024 * 1024, 32 * 1024);
    let offer = tx_mgr
        .prepare_outgoing(id_b.installation_id, "Alex".into(), &src_file)
        .unwrap();
    mgr_a
        .send_packet(
            id_b.installation_id,
            Packet::FileOffer {
                transfer_id: offer.transfer_id,
                file_name: offer.file_name.clone(),
                file_size: offer.file_size,
                sha256: offer.sha256.clone(),
                chunk_size: offer.chunk_size,
                resume_supported: true,
                password_hash: None,
            },
        )
        .await
        .unwrap();

    let mut transfer_done = false;
    timeout(Duration::from_secs(10), async {
        while !transfer_done {
            tokio::select! {
                Some(NetworkEvent::PacketReceived { from, packet }) = ev_rx_b.recv() => {
                    match packet {
                        Packet::FileOffer { transfer_id, file_name, file_size, sha256, chunk_size, .. } => {
                            rx_mgr.register_incoming_offer(transfer_id, from, "Farhan".into(), &file_name, file_size, sha256, chunk_size, None).unwrap();
                            rx_mgr.get_mut(transfer_id).unwrap().state = TransferState::Active;
                            mgr_b.send_packet(from, Packet::FileAccept { transfer_id, resume_offset: 0 }).await.unwrap();
                        }
                        Packet::FileChunk { transfer_id, offset, data_b64 } => {
                            let (next, done) = rx_mgr.write_received_chunk(transfer_id, offset, &data_b64).unwrap();
                            if let Some(sha) = done {
                                mgr_b.send_packet(from, Packet::FileComplete { transfer_id, verified_sha256: sha }).await.unwrap();
                            } else {
                                mgr_b.send_packet(from, Packet::FileAck { transfer_id, next_offset: next }).await.unwrap();
                            }
                        }
                        _ => {}
                    }
                }
                Some(NetworkEvent::PacketReceived { from, packet }) = ev_rx_a.recv() => {
                    match packet {
                        Packet::FileAccept { transfer_id, resume_offset } => {
                            tx_mgr.get_mut(transfer_id).unwrap().state = TransferState::Active;
                            if let Some((off, data)) = tx_mgr.read_next_chunk(transfer_id, resume_offset).unwrap() {
                                mgr_a.send_packet(from, Packet::FileChunk { transfer_id, offset: off, data_b64: data }).await.unwrap();
                            }
                        }
                        Packet::FileAck { transfer_id, next_offset } => {
                            if let Some((off, data)) = tx_mgr.read_next_chunk(transfer_id, next_offset).unwrap() {
                                mgr_a.send_packet(from, Packet::FileChunk { transfer_id, offset: off, data_b64: data }).await.unwrap();
                            }
                        }
                        Packet::FileComplete { verified_sha256, .. } => {
                            assert_eq!(verified_sha256, offer.sha256);
                            transfer_done = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    })
    .await
    .expect("timed out completing file transfer");

    let received_path = rx_mgr.get(offer.transfer_id).unwrap().final_path.clone();
    assert_eq!(fs::read(received_path).unwrap(), expected_bytes);

    cancel.cancel();
}

#[tokio::test]
async fn blocked_peer_cannot_connect() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();

    let st_a = Storage::open(&dir_a.path().join("a.db"), true, None).unwrap();
    let st_b = Storage::open(&dir_b.path().join("b.db"), true, None).unwrap();
    let id_a = st_a
        .load_or_create_identity("BlockedUser", "host-a")
        .unwrap();
    let id_b = st_b.load_or_create_identity("Defender", "host-b").unwrap();

    // Defender blocks A before A connects.
    st_b.upsert_peer(
        &id_a.to_public(),
        offcord::identity::PeerTrust::Blocked,
        None,
    )
    .unwrap();
    st_b.block_peer(id_a.installation_id, "untrusted").unwrap();

    let cancel = CancellationToken::new();
    let (ev_tx_a, mut ev_rx_a) = mpsc::channel(32);
    let (ev_tx_b, _ev_rx_b) = mpsc::channel(32);

    let net_cfg = NetworkConfig {
        tcp_port: 0,
        no_discovery: true,
        ..NetworkConfig::default()
    };

    let mgr_a = NetworkManager::start(
        id_a,
        net_cfg.clone(),
        st_a,
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_a,
        cancel.clone(),
    )
    .await
    .unwrap();
    let mgr_b = NetworkManager::start(
        id_b,
        net_cfg,
        st_b,
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_b,
        cancel.clone(),
    )
    .await
    .unwrap();

    let addr = format!("127.0.0.1:{}", mgr_b.local_addr.port())
        .parse()
        .unwrap();
    mgr_a.connect(addr).await.unwrap();

    let rejected = timeout(Duration::from_secs(5), async {
        while let Some(ev) = ev_rx_a.recv().await {
            if matches!(ev, NetworkEvent::PeerError { .. }) {
                return true;
            }
            if matches!(ev, NetworkEvent::PeerConnected(_)) {
                return false;
            }
        }
        false
    })
    .await
    .unwrap();

    assert!(rejected, "blocked peer must be rejected during handshake");
    cancel.cancel();
}

#[tokio::test]
async fn rename_is_advertised_in_new_handshakes() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let st_a = Storage::open(&dir_a.path().join("a.db"), true, None).unwrap();
    let st_b = Storage::open(&dir_b.path().join("b.db"), true, None).unwrap();

    let id_a = st_a.load_or_create_identity("Original", "host-a").unwrap();
    let id_b = st_b.load_or_create_identity("Bob", "host-b").unwrap();

    let cancel = CancellationToken::new();
    let (ev_tx_a, _ev_rx_a) = mpsc::channel(64);
    let (ev_tx_b, mut ev_rx_b) = mpsc::channel(64);
    let net_cfg = NetworkConfig {
        tcp_port: 0,
        no_discovery: true,
        ..NetworkConfig::default()
    };

    let mgr_a = NetworkManager::start(
        id_a.clone(),
        net_cfg.clone(),
        st_a,
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_a,
        cancel.clone(),
    )
    .await
    .unwrap();
    let mgr_b = NetworkManager::start(
        id_b.clone(),
        net_cfg,
        st_b,
        true,
        30,
        2 * 1024 * 1024,
        ev_tx_b,
        cancel.clone(),
    )
    .await
    .unwrap();

    mgr_a
        .command_sender()
        .send(NetworkCommand::UpdateIdentity {
            username: "RenamedLive".into(),
        })
        .await
        .unwrap();

    let addr = format!("127.0.0.1:{}", mgr_b.local_addr.port())
        .parse()
        .unwrap();
    mgr_a.connect(addr).await.unwrap();

    let seen = timeout(Duration::from_secs(10), async {
        while let Some(ev) = ev_rx_b.recv().await {
            if let NetworkEvent::PeerConnected(info) = ev {
                return info.identity.username;
            }
        }
        String::new()
    })
    .await
    .expect("handshake timed out");

    assert_eq!(seen, "RenamedLive");

    // Live rename broadcast reaches already-connected peers without reconnecting.
    mgr_a
        .command_sender()
        .send(NetworkCommand::BroadcastPacket {
            packet: Packet::ProfileUpdate {
                username: "RenamedAgain".into(),
                status: "Online".into(),
                description: String::new(),
            },
        })
        .await
        .unwrap();
    let live = timeout(Duration::from_secs(5), async {
        while let Some(ev) = ev_rx_b.recv().await {
            if let NetworkEvent::PacketReceived {
                packet: Packet::ProfileUpdate { username, .. },
                ..
            } = ev
            {
                return username;
            }
        }
        String::new()
    })
    .await
    .expect("profile update timed out");
    assert_eq!(live, "RenamedAgain");
    cancel.cancel();
}
