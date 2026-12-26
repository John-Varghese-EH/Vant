#![no_main]

use libfuzzer_sys::fuzz_target;
use vant_core::{AccessToken, NodeIdentity, VantInvite};

fuzz_target!(|data: &[u8]| {
    let raw = String::from_utf8_lossy(data);
    let _ = VantInvite::decode(&raw);

    if let Ok(identity) = NodeIdentity::generate() {
        let vk = identity.signing_key.verifying_key();
        let _ = AccessToken::verify(&raw, &vk, None);
    }
});
