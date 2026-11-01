//! X32 I/O signal addresses and decoders for the console's routing enums (signal-flow.md 2 and
//! 8, schema `data/schema/x32.json`). Everything here is plain data on the control side.
//!
//! Evidence: block enums, `/ch/xx/config/source` and `/outputs/*/src|pos` value lists are from
//! the schema (X32-Edit 4.4.1) and Maillot's protocol notes [O]. The numeric layout of the fw-4
//! user patch values (`/config/userrout/in` 0..168, `/config/userrout/out` 0..209) is inferred
//! [I] from the input order of the block enums and `fixtures/Rivers.scn` (`userrout/in 81..112`
//! = AES50-B 1-32, `userrout/out 169 170` = Out 1-2); `AUX/TB` channels 7/8 and the `AUX` input
//! block's partial replacements (`AN1-2` etc.) are [I] too.

use crate::topology::{
    StripRef, AUX_INS, BUSES, CHANNELS, EXT_AES50A_IN, EXT_AES50B_IN, EXT_AUX_IN, EXT_CARD_IN,
    EXT_LOCAL_IN, EXT_TALKBACK, FX_RETURNS, MATRICES,
};

/// AES50 channels per port.
pub const AES50_CHANNELS: usize = 48;
/// Local XLR inputs.
pub const LOCAL_INS: usize = 32;
/// Local aux inputs (jacks); the aux-in strips 7/8 default to the USB player L/R.
pub const LOCAL_AUX_INS: usize = 6;

/// A raw input signal, before the routing blocks. Each one is an engine external.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phys {
    /// Local XLR input `0..32` (silence / test signal).
    Local(u8),
    /// AES50-A input `0..48` (silence / test signal).
    Aes50A(u8),
    /// AES50-B input `0..48` (silence / test signal).
    Aes50B(u8),
    /// Card (X-USB) input `0..32`: the DAW's playback.
    Card(u8),
    /// Local aux input jack `0..6`.
    AuxIn(u8),
    /// USB player `0` = L, `1` = R.
    Usb(u8),
    /// Talkback microphone `0` = internal, `1` = external.
    Talkback(u8),
}

impl Phys {
    /// Engine external carrying this signal ([`crate::topology`] `EXT_*`).
    pub fn external(self) -> usize {
        match self {
            Phys::Local(k) => EXT_LOCAL_IN + k as usize,
            Phys::Aes50A(k) => EXT_AES50A_IN + k as usize,
            Phys::Aes50B(k) => EXT_AES50B_IN + k as usize,
            Phys::Card(k) => EXT_CARD_IN + k as usize,
            Phys::AuxIn(k) => EXT_AUX_IN + k as usize,
            Phys::Usb(s) => EXT_AUX_IN + LOCAL_AUX_INS + s as usize,
            Phys::Talkback(s) => EXT_TALKBACK + s as usize,
        }
    }

    /// Whether the index is in range for its kind.
    pub fn is_valid(self) -> bool {
        match self {
            Phys::Local(k) => (k as usize) < LOCAL_INS,
            Phys::Aes50A(k) | Phys::Aes50B(k) => (k as usize) < AES50_CHANNELS,
            Phys::Card(k) => (k as usize) < 32,
            Phys::AuxIn(k) => (k as usize) < LOCAL_AUX_INS,
            Phys::Usb(s) | Phys::Talkback(s) => s < 2,
        }
    }
}

/// An output-patch signal of the console (`/outputs/...`), before the output routing blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutSlot {
    /// `/outputs/main/01..16` ("Out 1-16").
    Main(u8),
    /// `/outputs/aux/01..06` (aux out jacks).
    Aux(u8),
    /// `/outputs/p16/01..16` (Ultranet).
    P16(u8),
    /// `/outputs/aes/01..02` (AES/EBU out).
    Aes(u8),
    /// `/outputs/rec/01..02` (USB recorder).
    Rec(u8),
}

/// A signal an output routing block (or a user-out entry) can select.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sig {
    /// Nothing (silence).
    None,
    /// A raw input.
    Phys(Phys),
    /// An output-patch signal.
    Out(OutSlot),
    /// Monitor (control room) `0` = L, `1` = R (silence until the monitor section, X038).
    Monitor(u8),
    /// User-in patch entry `0..32` (`/config/userrout/in`).
    UserIn(u8),
    /// User-out patch entry `0..48` (`/config/userrout/out`).
    UserOut(u8),
}

fn block_of(first: u8, f: impl Fn(u8) -> Sig) -> [Sig; 8] {
    std::array::from_fn(|i| f(first + i as u8))
}

/// Channels of an input block enum value (`/config/routing/IN|PLAY` fields `1-8..25-32`):
/// `AN1-8..AN25-32, A1-8..A41-48, B1-8..B41-48, CARD1-8..CARD25-32, UIN1-8..UIN25-32`.
pub fn input_block(e: u8) -> [Sig; 8] {
    match e {
        0..=3 => block_of(8 * e, |k| Sig::Phys(Phys::Local(k))),
        4..=9 => block_of(8 * (e - 4), |k| Sig::Phys(Phys::Aes50A(k))),
        10..=15 => block_of(8 * (e - 10), |k| Sig::Phys(Phys::Aes50B(k))),
        16..=19 => block_of(8 * (e - 16), |k| Sig::Phys(Phys::Card(k))),
        20..=23 => block_of(8 * (e - 20), Sig::UserIn),
        _ => [Sig::None; 8],
    }
}

/// Channels of an output block enum value (`/config/routing/AES50A|AES50B|CARD` fields, 36
/// values): the input blocks, then `OUT1-8, OUT9-16, P161-8, P169-16, AUX/CR` (aux out 1-6 +
/// monitor L/R), `AUX/TB` (aux in 1-6 + talkback int/ext [I]), `UOUT1-8..UOUT41-48`,
/// `UIN1-8..UIN25-32`.
pub fn output_block(e: u8) -> [Sig; 8] {
    match e {
        0..=19 => input_block(e),
        20 | 21 => block_of(8 * (e - 20), |k| Sig::Out(OutSlot::Main(k))),
        22 | 23 => block_of(8 * (e - 22), |k| Sig::Out(OutSlot::P16(k))),
        24 => block_of(0, |k| match k {
            0..=5 => Sig::Out(OutSlot::Aux(k)),
            _ => Sig::Monitor(k - 6),
        }),
        25 => block_of(0, |k| match k {
            0..=5 => Sig::Phys(Phys::AuxIn(k)),
            _ => Sig::Phys(Phys::Talkback(k - 6)),
        }),
        26..=31 => block_of(8 * (e - 26), Sig::UserOut),
        32..=35 => input_block(e - 12),
        _ => [Sig::None; 8],
    }
}

/// Channels of a local-output block (`/config/routing/OUT` field `f` = outputs `4f+1..4f+4`):
/// the same 36 values as [`output_block`], each naming the first (even `f`) or second (odd `f`)
/// half of that 8-block (`OUT1-4`/`OUT5-8`, `AUX/CR` 1-4 = aux out 1-4, 5-8 = aux 5-6 + monitor).
pub fn local_out_block(field: usize, e: u8) -> [Sig; 4] {
    let b = output_block(e);
    let h = (field % 2) * 4;
    std::array::from_fn(|i| b[h + i])
}

/// Aux inputs 1-6 for an aux block enum value (`/config/routing/IN|PLAY` field `AUX`):
/// `AUX1-4` (index 0) = the local aux jacks; then `AN1-2, AN1-4, AN1-6, A.., B.., CARD.., UIN..`
/// replace aux in `1..n` by that source's channels `1..n`, the rest stay local [I].
pub fn aux_block(e: u8) -> [Sig; LOCAL_AUX_INS] {
    let local = |k: u8| Sig::Phys(Phys::AuxIn(k));
    if e == 0 || e > 15 {
        return std::array::from_fn(|k| local(k as u8));
    }
    let g = (e - 1) / 3;
    let n = 2 * ((e - 1) % 3 + 1);
    let first = input_block([0, 4, 10, 16, 20][g as usize]);
    std::array::from_fn(|k| {
        if (k as u8) < n {
            first[k]
        } else {
            local(k as u8)
        }
    })
}

/// A `/config/userrout/in` value (0..168) [I]: `OFF, local 1-32, AES50-A 1-48, AES50-B 1-48,
/// card 1-32, aux in 1-6, talkback int, talkback ext`.
pub fn user_in(v: i32) -> Sig {
    let p = match v {
        1..=32 => Phys::Local((v - 1) as u8),
        33..=80 => Phys::Aes50A((v - 33) as u8),
        81..=128 => Phys::Aes50B((v - 81) as u8),
        129..=160 => Phys::Card((v - 129) as u8),
        161..=166 => Phys::AuxIn((v - 161) as u8),
        167 | 168 => Phys::Talkback((v - 167) as u8),
        _ => return Sig::None,
    };
    Sig::Phys(p)
}

/// A `/config/userrout/out` value (0..209) [I]: the [`user_in`] signals, then `Out 1-16,
/// P16 1-16, aux out 1-6, monitor L/R` (209: unknown, silence).
pub fn user_out(v: i32) -> Sig {
    match v {
        0..=168 => user_in(v),
        169..=184 => Sig::Out(OutSlot::Main((v - 169) as u8)),
        185..=200 => Sig::Out(OutSlot::P16((v - 185) as u8)),
        201..=206 => Sig::Out(OutSlot::Aux((v - 201) as u8)),
        207 | 208 => Sig::Monitor((v - 207) as u8),
        _ => Sig::None,
    }
}

/// What an `/outputs/*/src` value (0..76) selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutSrc {
    /// `OFF`.
    Off,
    /// A strip's tap, channel `ch` (main LR only: 0 = L, 1 = R).
    Strip(StripRef, u8),
    /// Monitor `0` = L, `1` = R.
    Monitor(u8),
    /// Talkback (the selected talkback microphone).
    Talkback,
}

/// Decode `/outputs/*/src`: `OFF, Main L, Main R, M/C, MixBus 01-16, Matrix 1-6, DirectOut Ch
/// 01-32, DirectOut Aux 1-8, DirectOut FX 1L-4R, Monitor L, Monitor R, Talkback` [O].
pub fn output_source(v: i32) -> OutSrc {
    const BUS: i32 = 4;
    const MTX: i32 = BUS + BUSES as i32;
    const CH: i32 = MTX + MATRICES as i32;
    const AUX: i32 = CH + CHANNELS as i32;
    const FX: i32 = AUX + AUX_INS as i32;
    const MON: i32 = FX + FX_RETURNS as i32;
    match v {
        1 | 2 => OutSrc::Strip(StripRef::Main, (v - 1) as u8),
        3 => OutSrc::Strip(StripRef::Mc, 0),
        BUS..MTX => OutSrc::Strip(StripRef::Bus((v - BUS) as u8), 0),
        MTX..CH => OutSrc::Strip(StripRef::Mtx((v - MTX) as u8), 0),
        CH..AUX => OutSrc::Strip(StripRef::Ch((v - CH) as u8), 0),
        AUX..FX => OutSrc::Strip(StripRef::AuxIn((v - AUX) as u8), 0),
        FX..MON => OutSrc::Strip(StripRef::FxRtn((v - FX) as u8), 0),
        74 | 75 => OutSrc::Monitor((v - MON) as u8),
        76 => OutSrc::Talkback,
        _ => OutSrc::Off,
    }
}

/// Decode `/outputs/*/pos` (`IN/LC, IN/LC+M, <-EQ, <-EQ+M, EQ->, EQ->+M, PRE, PRE+M, POST`)
/// into the strip [`crate::strip::tap`] and whether the output follows the strip's mute (`+M`;
/// `POST` is post-mute anyway).
pub fn output_tap(pos: i32) -> (u32, bool) {
    use crate::strip::tap;
    match pos {
        0 | 1 => (tap::IN, pos == 1),
        2 | 3 => (tap::PRE_EQ, pos == 3),
        4 | 5 => (tap::POST_EQ, pos == 5),
        6 | 7 => (tap::PRE, pos == 7),
        _ => (tap::POST, false),
    }
}

/// What a `/ch/xx/config/source` or `/auxin/xx/config/source` value (0..64) selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StripSrc {
    /// `OFF`.
    Off,
    /// Routed input `In 01-32` (`/config/routing/IN` or `PLAY` blocks).
    In(u8),
    /// Routed aux input `Aux 1-6` (the `AUX` block).
    Aux(u8),
    /// USB player `0` = L, `1` = R.
    Usb(u8),
    /// FX return `0..8` (`Fx 1L..4R`), one block late.
    FxRtn(u8),
    /// Mix bus `0..16` (bus POST), one block late.
    Bus(u8),
}

/// Decode a strip source: `OFF, In01-32, Aux 1-6, USB L, USB R, Fx 1L..Fx 4R, Bus 01-16` [O].
pub fn strip_source(v: i32) -> StripSrc {
    match v {
        1..=32 => StripSrc::In((v - 1) as u8),
        33..=38 => StripSrc::Aux((v - 33) as u8),
        39 | 40 => StripSrc::Usb((v - 39) as u8),
        41..=48 => StripSrc::FxRtn((v - 41) as u8),
        49..=64 => StripSrc::Bus((v - 49) as u8),
        _ => StripSrc::Off,
    }
}

/// Strips whose mute an output `+M` tap can follow: 48 input strips, 16 busses, main LR,
/// M/C, 6 matrices.
pub const MUTE_STRIPS: usize = CHANNELS + AUX_INS + FX_RETURNS + BUSES + 2 + MATRICES;

/// Index of `s` among the [`MUTE_STRIPS`].
pub fn mute_index(s: StripRef) -> usize {
    let base = CHANNELS + AUX_INS + FX_RETURNS;
    match s {
        StripRef::Bus(b) => base + b as usize,
        StripRef::Main => base + BUSES,
        StripRef::Mc => base + BUSES + 1,
        StripRef::Mtx(m) => base + BUSES + 2 + m as usize,
        s => s.input_index().expect("input strip"),
    }
}

/// Strip at mute index `i` (inverse of [`mute_index`]).
pub fn mute_strip(i: usize) -> StripRef {
    let base = CHANNELS + AUX_INS + FX_RETURNS;
    match i {
        i if i < base => StripRef::input(i),
        i if i < base + BUSES => StripRef::Bus((i - base) as u8),
        i if i == base + BUSES => StripRef::Main,
        i if i == base + BUSES + 1 => StripRef::Mc,
        i => StripRef::Mtx((i - base - BUSES - 2) as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strip::tap;

    #[test]
    fn block_enums() {
        assert_eq!(input_block(0)[0], Sig::Phys(Phys::Local(0)));
        assert_eq!(input_block(3)[7], Sig::Phys(Phys::Local(31)));
        assert_eq!(input_block(9)[7], Sig::Phys(Phys::Aes50A(47)));
        assert_eq!(input_block(10)[0], Sig::Phys(Phys::Aes50B(0)));
        assert_eq!(input_block(19)[7], Sig::Phys(Phys::Card(31)));
        assert_eq!(input_block(23)[0], Sig::UserIn(24));
        assert_eq!(output_block(21)[0], Sig::Out(OutSlot::Main(8)));
        assert_eq!(output_block(23)[7], Sig::Out(OutSlot::P16(15)));
        assert_eq!(output_block(24)[5], Sig::Out(OutSlot::Aux(5)));
        assert_eq!(output_block(24)[6], Sig::Monitor(0));
        assert_eq!(output_block(25)[0], Sig::Phys(Phys::AuxIn(0)));
        assert_eq!(output_block(25)[7], Sig::Phys(Phys::Talkback(1)));
        assert_eq!(output_block(31)[7], Sig::UserOut(47));
        assert_eq!(output_block(32)[0], Sig::UserIn(0));
        assert_eq!(output_block(35)[7], Sig::UserIn(31));
        // OUT field 1 (outputs 5-8) "OUT13-16" is enum 21's second half
        assert_eq!(
            local_out_block(1, 21),
            [12, 13, 14, 15].map(|k| Sig::Out(OutSlot::Main(k)))
        );
        assert_eq!(local_out_block(0, 24)[3], Sig::Out(OutSlot::Aux(3)));
        assert_eq!(local_out_block(1, 24)[2], Sig::Monitor(0));
    }

    #[test]
    fn aux_block_partial_replacement() {
        let a = aux_block(0);
        assert!(a
            .iter()
            .enumerate()
            .all(|(k, &s)| s == Sig::Phys(Phys::AuxIn(k as u8))));
        // "CARD1-4": aux 1-4 from card 1-4, aux 5-6 local
        let c = aux_block(1 + 3 * 3 + 1);
        assert_eq!(c[3], Sig::Phys(Phys::Card(3)));
        assert_eq!(c[4], Sig::Phys(Phys::AuxIn(4)));
        // "UIN1-6"
        assert_eq!(aux_block(15)[5], Sig::UserIn(5));
    }

    #[test]
    fn user_patch_values() {
        assert_eq!(user_in(0), Sig::None);
        assert_eq!(user_in(81), Sig::Phys(Phys::Aes50B(0)));
        assert_eq!(user_in(112), Sig::Phys(Phys::Aes50B(31)));
        assert_eq!(user_in(160), Sig::Phys(Phys::Card(31)));
        assert_eq!(user_in(168), Sig::Phys(Phys::Talkback(1)));
        assert_eq!(user_out(169), Sig::Out(OutSlot::Main(0)));
        assert_eq!(user_out(200), Sig::Out(OutSlot::P16(15)));
        assert_eq!(user_out(206), Sig::Out(OutSlot::Aux(5)));
        assert_eq!(user_out(208), Sig::Monitor(1));
        assert_eq!(user_out(209), Sig::None);
    }

    #[test]
    fn sources_and_taps() {
        assert_eq!(output_source(0), OutSrc::Off);
        assert_eq!(output_source(2), OutSrc::Strip(StripRef::Main, 1));
        assert_eq!(output_source(4), OutSrc::Strip(StripRef::Bus(0), 0));
        assert_eq!(output_source(22), OutSrc::Strip(StripRef::Mtx(2), 0));
        assert_eq!(output_source(50), OutSrc::Strip(StripRef::Ch(24), 0));
        assert_eq!(output_source(65), OutSrc::Strip(StripRef::AuxIn(7), 0));
        assert_eq!(output_source(73), OutSrc::Strip(StripRef::FxRtn(7), 0));
        assert_eq!(output_source(75), OutSrc::Monitor(1));
        assert_eq!(output_source(76), OutSrc::Talkback);
        assert_eq!(output_tap(7), (tap::PRE, true));
        assert_eq!(output_tap(2), (tap::PRE_EQ, false));
        assert_eq!(output_tap(8), (tap::POST, false));
        assert_eq!(strip_source(28), StripSrc::In(27));
        assert_eq!(strip_source(40), StripSrc::Usb(1));
        assert_eq!(strip_source(41), StripSrc::FxRtn(0));
        assert_eq!(strip_source(64), StripSrc::Bus(15));
        for i in 0..MUTE_STRIPS {
            assert_eq!(mute_index(mute_strip(i)), i);
        }
        assert_eq!(Phys::Usb(1).external(), EXT_AUX_IN + 7);
    }
}
