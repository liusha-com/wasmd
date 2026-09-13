#![no_main]
mod c_api_driver;
libfuzzer_sys::fuzz_target!(|data: &[u8]| c_api_driver::exercise(data));
