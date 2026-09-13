//! Actual Rust layout checks paired with generated C11/C++17 static assertions.
use wasmd_c_api::{CValue, HostCallback, Status};

#[test]
fn abi_layout_and_nullable_callback_match_supported_64_bit_hosts() {
    assert_eq!(std::mem::size_of::<usize>(), 8);
    assert_eq!(std::mem::size_of::<CValue>(), 16);
    assert_eq!(std::mem::align_of::<CValue>(), 8);
    assert_eq!(std::mem::offset_of!(CValue, tag), 0);
    assert_eq!(std::mem::offset_of!(CValue, reserved), 4);
    assert_eq!(std::mem::offset_of!(CValue, bits), 8);
    assert_eq!(std::mem::size_of::<Status>(), 4);
    assert_eq!(std::mem::size_of::<Option<HostCallback>>(), 8);
}
