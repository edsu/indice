//! A response body, through the chunked, gzip, deflate and brotli decoding
//! indexing does before reading it for text.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| indice_lib::fuzz::http_body(data));
