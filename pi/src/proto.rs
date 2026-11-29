//! Wire format of the UDP reports the ESP32 nodes send once per cycle.
//!
//! Header (11 bytes, little-endian):
//!   magic  [u8;4] = "MCU1"
//!   ver    u8     = 1
//!   rx     u8     node id that received these measurements
//!   cycle  u32    cycle number the measurements belong to
//!   n_rec  u8     number of records that follow; bit 7 marks a keepalive —
//!                  the node is alive but measured nothing this cycle, so the
//!                  hub must not treat it as a reading
//!
//! Record (12 bytes), one per transmitting node:
//!   tx     u8     node id that transmitted
//!   pkts   u8     probes actually received in that slot
//!   rssi   i8     mean RSSI, dBm
//!   flags  u8     reserved
//!   amp    f32    mean CSI amplitude over valid subcarriers and probes
//!   var    f32    variance of the per-probe amplitude within the slot

pub const MAGIC: [u8; 4] = *b"MCU1";
pub const VERSION: u8 = 1;
pub const HDR_LEN: usize = 11;
pub const REC_LEN: usize = 12;

#[derive(Debug, Clone, Copy)]
pub struct Record {
    pub tx: u8,
    pub pkts: u8,
    pub rssi: i8,
    pub amp: f32,
    pub var: f32,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub rx: u8,
    pub cycle: u32,
    pub records: Vec<Record>,
    /// Liveness only: carries no measurement, and must not advance the cycle.
    pub keepalive: bool,
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
fn f32le(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Returns None for anything that isn't a well-formed report.
pub fn parse(buf: &[u8]) -> Option<Report> {
    if buf.len() < HDR_LEN || buf[0..4] != MAGIC || buf[4] != VERSION {
        return None;
    }
    let rx = buf[5];
    if rx as usize >= crate::hub::N {
        return None;
    }
    let cycle = u32le(&buf[6..10]);
    let keepalive = buf[10] & 0x80 != 0;
    let n = (buf[10] & 0x7f) as usize;
    if buf.len() < HDR_LEN + n * REC_LEN {
        return None;
    }
    let mut records = Vec::with_capacity(n);
    for i in 0..n {
        let o = HDR_LEN + i * REC_LEN;
        let tx = buf[o];
        if tx as usize >= crate::hub::N || tx == rx {
            continue;
        }
        records.push(Record {
            tx,
            pkts: buf[o + 1],
            rssi: buf[o + 2] as i8,
            amp: f32le(&buf[o + 4..o + 8]),
            var: f32le(&buf[o + 8..o + 12]),
        });
    }
    Some(Report { rx, cycle, records, keepalive })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(rx: u8, cycle: u32, recs: &[(u8, u8, i8, f32, f32)]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&MAGIC);
        v.push(VERSION);
        v.push(rx);
        v.extend_from_slice(&cycle.to_le_bytes());
        v.push(recs.len() as u8);
        for (tx, pkts, rssi, amp, var) in recs {
            v.push(*tx);
            v.push(*pkts);
            v.push(*rssi as u8);
            v.push(0);
            v.extend_from_slice(&amp.to_le_bytes());
            v.extend_from_slice(&var.to_le_bytes());
        }
        v
    }

    #[test]
    fn round_trip() {
        let buf = build(2, 77, &[(0, 12, -48, 18.5, 0.25), (1, 11, -51, 20.0, 0.1)]);
        let r = parse(&buf).expect("parses");
        assert_eq!(r.rx, 2);
        assert_eq!(r.cycle, 77);
        assert_eq!(r.records.len(), 2);
        assert_eq!(r.records[0].tx, 0);
        assert_eq!(r.records[0].pkts, 12);
        assert_eq!(r.records[0].rssi, -48);
        assert!((r.records[0].amp - 18.5).abs() < 1e-6);
        assert!((r.records[1].var - 0.1).abs() < 1e-6);
    }

    #[test]
    fn rejects_junk() {
        assert!(parse(b"hello").is_none());
        let mut bad = build(0, 1, &[(1, 1, -40, 1.0, 0.0)]);
        bad[0] = b'X';
        assert!(parse(&bad).is_none());
        // truncated record
        let short = &build(0, 1, &[(1, 1, -40, 1.0, 0.0)])[..HDR_LEN + 4];
        assert!(parse(short).is_none());
        // a node reporting itself as transmitter is dropped, not fatal
        let selfie = build(1, 1, &[(1, 5, -40, 1.0, 0.0)]);
        assert_eq!(parse(&selfie).unwrap().records.len(), 0);
    }
}
