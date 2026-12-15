#![no_main]

use libfuzzer_sys::fuzz_target;
use seedpipe_engine::{
    container::{Probed, duration_ms},
    probe,
};

// The container header readers: the resume-time prober over a file whose bytes
// are only partly in memory, and the stream-rate prober over a head slice.
// Input: an 8-byte little-endian claimed file length (at least the body's),
// a 2-byte count of resident bytes, then the body.
fuzz_target!(|data: &[u8]| {
    let _ = probe::duration(data);
    let _ = probe::mp4_tail_offset(data);

    let Some((head, body)) = data.split_at_checked(10) else {
        return;
    };
    let mut claimed = [0u8; 8];
    claimed.copy_from_slice(&head[..8]);
    let len = u64::from_le_bytes(claimed).max(body.len() as u64);
    let resident = usize::from(u16::from_le_bytes([head[8], head[9]])).min(body.len());
    // The seek index the stream-rate prober finds in a head.
    for bytes in [data, body] {
        if let Some(r) = probe::index_range(bytes, len) {
            assert!(r.start < r.end && r.end <= len, "{r:?} past {len}");
            assert!(r.end - r.start <= probe::MAX_INDEX, "{r:?}");
        }
    }
    let mut reads = 0u32;
    let probed = duration_ms(len, &mut |off, buf| {
        reads += 1;
        let Ok(off) = usize::try_from(off) else {
            return 0;
        };
        let end = off.saturating_add(buf.len()).min(resident);
        let n = end.saturating_sub(off);
        if n > 0 {
            buf[..n].copy_from_slice(&body[off..end]);
        }
        n
    });
    assert!(reads <= 192, "{reads} reads");
    if let Probed::Ms(ms) = probed {
        assert!(ms <= 1000 * 3600 * 1000, "{ms} ms");
    }
});
