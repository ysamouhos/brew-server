//! Levels in dBm.
//!
//! A station that has a measuring table for a cell (FlowStation: RF page, "RX alignment
//! (dBm)") knows what its dBFS readings are in dBm at a reference point. To a server that offers
//! the Brew extension `rssi-dbm` it reports that per radio in the RSSI message: `"rssi_dbm"` next
//! to `"rssi_dbfs"` ([`Dbm`], taken as it is).
//!
//! The S value is the station's arithmetic (`tetra_core::rx_level` there; keep the two the
//! same): [`s_value`] is the S value above 30 MHz (IARU Region 1 R.1).
//!
//! dBFS is never replaced: a station without a table, with another receive setting than the
//! table was measured at, or an older one reports dBFS only, and everything shows dBFS then.

use serde::{Deserialize, Serialize};

/// S9 above 30 MHz, in dBm.
pub const S9_DBM: f32 = -93.0;
/// An S unit, in dB.
pub const S_UNIT_DB: f32 = 6.0;

/// A level in dBm as a station reported it, with what has to be said about it.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Dbm {
    pub dbm: f32,
    /// Outside the range the table was measured over: continued, an estimate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cont: bool,
    /// A correction for the path in front of the SDR is included.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ant: bool,
    /// From a table of the device type, not measured on this device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typ: bool,
}

impl Dbm {
    /// From the fields of an RSSI message; `None` without a usable `rssi_dbm`.
    pub fn of(dbm: Option<f32>, cont: bool, ant: bool, typ: bool) -> Option<Self> {
        let dbm = dbm.filter(|d| d.is_finite() && (-250.0..=60.0).contains(d))?;
        Some(Self { dbm, cont, ant, typ })
    }

    /// `-85.0 dBm / S9 + 8 dB`, with `≈` in front when it is an estimate.
    pub fn text(&self) -> String { format!("{}{}", if self.cont || self.typ { "≈ " } else { "" }, text(self.dbm)) }
}

/// The S value of a level above 30 MHz: S9 is -93 dBm, an S unit is 6 dB. Below S9 the S unit
/// reached (S7 from -105 dBm on); from S9 on the whole dB above it. Returns (S, dB over S9).
pub fn s_value(dbm: f32) -> (u8, f32) {
    if dbm >= S9_DBM { return (9, (dbm - S9_DBM).round()); }
    ((9.0 + ((dbm - S9_DBM) / S_UNIT_DB).floor()).max(0.0) as u8, 0.0)
}

/// `S7`, `S9`, `S9 + 12 dB`.
pub fn s_text(dbm: f32) -> String {
    let (s, over) = s_value(dbm);
    if over >= 1.0 { format!("S9 + {} dB", over as i32) } else { format!("S{s}") }
}

/// `-85.0 dBm / S9 + 8 dB`.
pub fn text(dbm: f32) -> String { format!("{dbm:.1} dBm / {}", s_text(dbm)) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s_value_above_30_mhz() {
        assert_eq!(s_text(-93.0), "S9");
        assert_eq!(s_text(-31.0), "S9 + 62 dB");
        assert_eq!(s_text(-99.0), "S8");
        assert_eq!(s_text(-99.1), "S7", "an S unit counts when it is reached");
        assert_eq!(s_text(-105.0), "S7");
        assert_eq!(s_text(-200.0), "S0");
        assert_eq!(text(-31.0), "-31.0 dBm / S9 + 62 dB");
        assert_eq!(Dbm { dbm: -85.0, cont: true, ..Default::default() }.text(), "≈ -85.0 dBm / S9 + 8 dB");
    }
}
