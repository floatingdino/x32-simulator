//! The effective mute of a strip, computed in ONE place for every consumer: the RT mix composer
//! ([`super::MixLogic`]: fader-section mute -> `POST`, `L/R`, and every send) and the routing
//! table's `+M` output taps ([`crate::routing::RoutingControl::config`]).
//!
//! A strip is muted when its `mix/on` is OFF, when it is a member (`grp/mute` bit) of an active
//! mute group (`/config/mute/N` ON), or when it is a member (`grp/dca` bit) of a DCA whose `on`
//! (the DCA mute switch) is OFF \[O]\[S]\[I]. DCA faders scale the member's fader ([`MuteState::dca_gain`],
//! the product of all assigned DCAs, i.e. the sum in dB) and act on `POST` only.
//!
//! `/config/mono/link` ("M/C depends on Main LR", X065): the M/C strip is also muted while main
//! LR is ([`MuteState::mc_link`]); its level follows the main LR fader in the composer
//! ([`super::MixLogic`]), like a DCA [S: forum reports; mute: I].
//!
//! X038 (DCA / mute groups / solo) extends this type (e.g. mute-safe, solo-in-place) rather than
//! adding a second computation.

use crate::routing::addr::MUTE_STRIPS;
use crate::topology::MATRICES;

/// Number of strips with a mute ([`crate::routing::addr::mute_index`] order: 48 input strips,
/// 16 busses, main LR, M/C, 6 matrices).
pub const STRIPS: usize = MUTE_STRIPS;
/// DCAs.
pub const DCAS: usize = 8;
/// Mute groups.
pub const MUTE_GROUPS: usize = 6;
/// Main LR's index ([`crate::routing::addr::mute_index`] order).
pub const MAIN: usize = STRIPS - MATRICES - 2;
/// M/C's index.
pub const MC: usize = MAIN + 1;

/// Everything the effective mute and the DCA gain depend on (raw console state).
#[derive(Debug, Clone, PartialEq)]
pub struct MuteState {
    /// `mix/on` per strip (ON = not muted).
    pub on: [bool; STRIPS],
    /// `grp/dca` bitset per strip (bit `k` = DCA `k + 1`).
    pub dca: [u8; STRIPS],
    /// `grp/mute` bitset per strip (bit `k` = mute group `k + 1`).
    pub mgrp: [u8; STRIPS],
    /// Active mute groups (`/config/mute/N` ON), bit `k` = group `k + 1`.
    pub groups: u8,
    /// DCAs whose `on` is OFF (DCA muted), bit `k` = DCA `k + 1`.
    pub dca_muted: u8,
    /// Linear gain of each DCA fader.
    pub dca_gain: [f32; DCAS],
    /// `/config/mono/link` ON: M/C follows main LR's mute (and fader, in the composer).
    pub mc_link: bool,
}

impl Default for MuteState {
    fn default() -> Self {
        Self {
            on: [true; STRIPS],
            dca: [0; STRIPS],
            mgrp: [0; STRIPS],
            groups: 0,
            dca_muted: 0,
            dca_gain: [1.0; DCAS],
            mc_link: false,
        }
    }
}

impl MuteState {
    /// Effective mute of strip `i`: its own ([`MuteState::own_muted`]), and for M/C with
    /// [`MuteState::mc_link`] also main LR's. RT-safe.
    #[inline]
    pub fn muted(&self, i: usize) -> bool {
        self.own_muted(i) || (i == MC && self.mc_link && self.own_muted(MAIN))
    }

    /// Strip `i`'s own mute: `mix/on` OFF, an active mute group or a muted DCA. RT-safe.
    #[inline]
    pub fn own_muted(&self, i: usize) -> bool {
        !self.on[i] || self.mgrp[i] & self.groups != 0 || self.dca[i] & self.dca_muted != 0
    }

    /// Product of the gains of the DCAs strip `i` is assigned to (1 when none). RT-safe.
    #[inline]
    pub fn dca_gain(&self, i: usize) -> f32 {
        let bits = self.dca[i];
        if bits == 0 {
            return 1.0;
        }
        let mut g = 1.0;
        for (k, &d) in self.dca_gain.iter().enumerate() {
            if bits >> k & 1 != 0 {
                g *= d;
            }
        }
        g
    }

    /// Effective mute of every strip.
    pub fn all_muted(&self) -> [bool; STRIPS] {
        std::array::from_fn(|i| self.muted(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_sources_combine() {
        let mut m = MuteState::default();
        assert!(!m.muted(3));
        m.on[3] = false;
        assert!(m.muted(3));
        m.on[3] = true;
        m.mgrp[3] = 0b10;
        assert!(!m.muted(3));
        m.groups = 0b10;
        assert!(m.muted(3));
        m.groups = 0;
        m.dca[3] = 0b101;
        m.dca_muted = 0b100;
        assert!(m.muted(3));
        m.dca_muted = 0;
        m.dca_gain[0] = 0.5;
        m.dca_gain[2] = 0.25;
        assert_eq!(m.dca_gain(3), 0.125);
        assert_eq!(m.dca_gain(4), 1.0);
    }

    #[test]
    fn mc_link_follows_main_mute() {
        let mut m = MuteState::default();
        m.on[MAIN] = false;
        assert!(m.muted(MAIN) && !m.muted(MC));
        m.mc_link = true;
        assert!(m.muted(MC));
        assert!(!m.own_muted(MC));
        m.on[MAIN] = true;
        m.mgrp[MAIN] = 1;
        m.groups = 1;
        assert!(m.muted(MC));
        m.groups = 0;
        assert!(!m.muted(MC));
        // M/C's own mute never mutes main LR
        m.on[MC] = false;
        assert!(!m.muted(MAIN));
    }
}
