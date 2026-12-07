//! A request's path, query and a header value, as anyone reaching the server
//! can send them.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| indice_lib::fuzz::request(data));
