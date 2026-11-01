//! Gain laws of the X32 mix: fader / level taper, pan, balance and LCR laws, and the constants
//! that hardware verification may have to change (one place each).
//!
//! Evidence tags as in `docs/research/signal-flow.md` (section 12, open question 5).
//!
//! * **Fader / level taper** [O appendix]: the store holds the 1024-step fader (161-step level)
//!   position and x32-model converts it to dB with the 4-segment law (`f >= 0.5: 40f - 30`,
//!   `>= 0.25: 80f - 50`, `>= 0.0625: 160f - 70`, else `480f - 90`, 0 = -oo); the engine gets dB
//!   through `Conv::DbToGain` and applies `10^(dB/20)` ([`db_gain`], -oo = 0). Pinned by
//!   `mix::tests::fader_taper_is_the_x32_law`.
//! * **Pan** ([`PAN_LAW`]): constant power, -3 dB at centre (`gL = cos t, gR = sin t, t = (p + 1)
//!   pi/4`). Not documented by Behringer; chosen because (a) -3 dB centre is what X32 users
//!   commonly report for LR pans (forum lore, unverified: \[I]), (b) every linked pair in a console-written
//!   scene stores odd = -100 / even = +100 (`fixtures/Rivers.scn`: `/ch/07/mix .. -100`,
//!   `/ch/08/mix .. +100`, all `bus`, `auxin`, `fxrtn` pairs, and the sends `/ch/07/mix/01 .. -100`),
//!   which with this law gives each side at exactly 0 dB on its own side (a stereo pair is
//!   unity), and (c) it is the WING default (wing-engine `mix::law`). The same law serves sends to
//!   linked bus / matrix pairs (send pan). Verify with `tools/verify-hardware`: a -20 dBFS tone on
//!   ch 1 panned C must read -23 dBFS on main L and R.
//! * **Main LR balance** ([`MAIN_BALANCE_LAW`]): 0 dB at centre, the far side follows the
//!   constant-power taper (a stereo master must be unity at centre) \[I].
//! * **LCR** ([`lcr_gains`]): with `/config/mono/mode` LCR, a strip assigned to both LR and M/C
//!   pans across L-C-R with constant power between neighbours: -100 = L only, 0 = C only, +100 =
//!   R only, -50 = L and C at -3 dB \[I]. The centre leg is then scaled by `mlevel`.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, SQRT_2};

/// A pan law: `(gL, gR)` for a pan of -100 (left) .. +100 (right).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanLaw {
    /// Constant power, -3 dB at centre: `gL = cos t`, `gR = sin t`, `t = (p+1) pi/4`.
    ConstPower,
    /// Balance, 0 dB at centre, the far side follows the constant-power taper
    /// (`min(1, sqrt2 cos t)`).
    Balance,
    /// Linear balance, 0 dB at centre, far side `1 - |p|` (the X021 placeholder).
    LinearBalance,
}

impl PanLaw {
    /// `(gL, gR)` for `pan` in -100..+100.
    #[inline]
    pub fn gains(self, pan: f32) -> (f32, f32) {
        let p = if pan.is_finite() {
            (pan / 100.0).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        match self {
            PanLaw::ConstPower => {
                if p <= -1.0 {
                    return (1.0, 0.0);
                }
                if p >= 1.0 {
                    return (0.0, 1.0);
                }
                let t = (p + 1.0) * FRAC_PI_4;
                (t.cos(), t.sin())
            }
            PanLaw::Balance => {
                let t = (p + 1.0) * FRAC_PI_4;
                let l = if p <= 0.0 {
                    1.0
                } else {
                    (SQRT_2 * t.cos()).clamp(0.0, 1.0)
                };
                let r = if p >= 0.0 {
                    1.0
                } else {
                    (SQRT_2 * t.sin()).clamp(0.0, 1.0)
                };
                (l, r)
            }
            PanLaw::LinearBalance => ((1.0 - p).min(1.0), (1.0 + p).min(1.0)),
        }
    }
}

/// THE pan law of mono strips into LR (channels, aux ins, FX returns, busses) and of send pans
/// into linked bus / matrix pairs. Single constant for hardware verification (module docs).
pub const PAN_LAW: PanLaw = PanLaw::ConstPower;

/// Main LR `mix/pan` (balance) and the send pan of main LR into a linked matrix pair.
pub const MAIN_BALANCE_LAW: PanLaw = PanLaw::Balance;

/// Stereo source (main LR) into an unlinked (mono) matrix: each side at this gain, i.e. `(L + R)
/// / 2`, so a centred mono signal (each side at -3 dB) reaches the matrix at the level it reaches
/// each LR side \[I].
pub const STEREO_TO_MONO: f32 = 0.5;

/// Whether a `GRP` (subgroup) send applies its level: no, a subgroup send is an assignment
/// (post-fader, post-pan at unity, `on` switches it) as on the WING \[I] (signal-flow.md 7, open
/// question 6). `fixtures/Rivers.scn` has the drum channels' GRP sends at `-oo`
/// (`/ch/01/mix/13 ON -oo +0 GRP 0`) in a scene that uses bus 13/14 as the drum subgroup.
pub const GRP_USES_LEVEL: bool = false;

/// Whether the effective mute (strip mute, mute groups, DCA mute) also silences the strip's sends
/// at every tap (`IN/LC` .. `PRE` included). On the X32 a muted channel drops out of the monitor
/// (pre-fader) mixes too; only *outputs* offer an un-muted tap choice (`PRE` vs `PRE+M`) \[W]\[I].
pub const SENDS_FOLLOW_MUTE: bool = true;

/// Linear gain of a fader / send level in dB (`-oo` = [`x32_model::FADER_MIN_DB`] -> 0).
#[inline]
pub fn db_gain(db: f32) -> f32 {
    if db.is_nan() || db <= x32_model::FADER_MIN_DB {
        0.0
    } else {
        10f32.powf(db.min(10.0) / 20.0)
    }
}

/// LCR pan: `(gL, gC, gR)` for `pan` -100..+100 (module docs).
#[inline]
pub fn lcr_gains(pan: f32) -> (f32, f32, f32) {
    let p = if pan.is_finite() {
        (pan / 100.0).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if p <= -1.0 {
        (1.0, 0.0, 0.0)
    } else if p >= 1.0 {
        (0.0, 0.0, 1.0)
    } else if p == 0.0 {
        (0.0, 1.0, 0.0)
    } else if p < 0.0 {
        let t = (p + 1.0) * FRAC_PI_2;
        (t.cos(), t.sin(), 0.0)
    } else {
        let t = p * FRAC_PI_2;
        (0.0, t.cos(), t.sin())
    }
}
