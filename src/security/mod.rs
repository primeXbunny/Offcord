pub mod crypto;
pub mod rate_limit;
pub mod tls;

pub use crypto::{
    aead_decrypt, aead_encrypt, derive_local_key_argon2, derive_pairwise_key,
    generate_random_bytes, generate_room_key, hash_password_argon2, sign_direct_message,
    sign_handshake_transcript, sign_message_delete, sign_message_edit, sign_room_message,
    verify_direct_message, verify_handshake_transcript, verify_message_delete,
    verify_message_edit, verify_password_argon2, verify_room_message,
};
pub use rate_limit::{RateLimiter, validate_room_name, validate_text_message};
pub use tls::{build_client_config, build_server_config, ensure_tls_provider};
