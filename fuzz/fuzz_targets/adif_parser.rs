#![no_main]

use digital_ham_radio_logbook::adif::parse_bytes;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Byte-level entry point: Latin-1/UTF-16 transcoding is part of the
    // attack surface, so non-UTF-8 input must reach the parser too.
    let _ = parse_bytes(data);
});
