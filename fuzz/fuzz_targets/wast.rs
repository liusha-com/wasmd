#![no_main]

use libfuzzer_sys::fuzz_target;
use wast::{Wast, lexer::Lexer, parser};

fuzz_target!(|data: &[u8]| {
    if let Ok(source) = std::str::from_utf8(data) {
        let mut lexer = Lexer::new(source);
        lexer.allow_confusing_unicode(true);
        if let Ok(buffer) = parser::ParseBuffer::new_with_lexer(lexer) {
            let _ = parser::parse::<Wast<'_>>(&buffer);
        }
    }
});
