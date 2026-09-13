#![no_std]
#![no_main]

// Compiled by check-m23-4.ps1, never downloaded or loaded implicitly.
#[no_mangle]
#[inline(never)]
pub extern "C" fn debug_trap() {
    let _value = 42_u32;
    core::arch::wasm32::unreachable();
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {}
}
