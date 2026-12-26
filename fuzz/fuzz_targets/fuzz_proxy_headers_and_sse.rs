#![no_main]

use libfuzzer_sys::fuzz_target;
use vant_proxy::translate::{anthropic_to_openai_request, AnthropicSseTranslator};

fuzz_target!(|data: &[u8]| {
    let raw = String::from_utf8_lossy(data);

    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(data) {
        let _ = anthropic_to_openai_request(&json, None);
    }

    let mut translator = AnthropicSseTranslator::new("fuzz-model".to_string());
    for line in raw.lines() {
        let _ = translator.feed_line(line);
    }
    let _ = translator.finish();
});
