//! The X32 console's bindings: which x32-model parameter reaches which graph node, block and
//! parameter number ([`bind_console`]), and the parameter numbering of every strip slot block
//! ([`layout`]) that the DSP tasks (X031-X037, X040) implement `StripBlock::set_param` against.
//!
//! | store parameters | node | block | delivered as |
//! |---|---|---|---|
//! | `<strip>/mix/{on,fader,pan,st,mono,mlevel}`, `<strip>/grp/{dca,mute}` | strip, main, M/C | `MIX` | mix composer ([`crate::mix`]): `param::{FADER, MUTE, PAN_L, PAN_R}`, LR / M/C assign gains |
//! | `<input>/mix/NN/{on,level,pan,type,panFollow}` | bus NN (pair) | `MIX` | mix composer: `SEND + bus_send(strip, tap)` gains |
//! | `/bus/NN/mix/MM`, `/main/{st,m}/mix/MM` | matrix MM (pair) | `MIX` | mix composer: matrix send gains |
//! | `/config/mute/N`, `/dca/N/{on,fader}`, `/config/{bus,mtx}link`, `/config/mono/{mode,link}` | (all strips) | `MIX` | mix composer: effective mute, DCA gain, links, LCR; bus / matrix `param::LINK_PAIR` + partner gains `param::PAIR_SEND` (X037) |
//! | `/-stat/solosw/NN`, `/-stat/keysolo`, `/config/solo/*`, `/config/talk[/A,/B]/*`, `/-stat/talk/{A,B}`, `/config/osc/*`, `/-stat/osc/on` | monitor, generator, bus / main / M/C / matrix | `MIX` | monitor composer ([`crate::mix::monitor`], X038): monitor send gains + level / dim / mono / delay, generator gains, injection send gains |
//! | `/config/tape/{gainL,gainR}` | output router | `MIX` | `OutputRouter::REC_GAIN + 0/1`, linear: USB recorder input trim on the `/outputs/rec` L/R signal (X065) |
//! | `/outputs/main/NN/delay/{on,time}` | output router | `MIX` | `OutputRouter::DELAY_ON / DELAY_MS + NN-1` (0/1, ms); applied wherever output NN is patched (`RoutingTable::delay`, X037) |
//! | `<strip>/{preamp,delay}` | strip | `slot(Input)` | [`layout::input`] |
//! | `<strip>/gate[/filter]` | strip | `slot(Gate)` | [`layout::gate`] |
//! | `<strip>/dyn[/filter]` | strip | `slot(Dyn)` | [`layout::dynamics`] |
//! | `<strip>/eq[/B]` | strip | `slot(Eq)` | [`layout::eq`] |
//! | `<strip>/insert` | strip | `slot(Insert)` | [`layout::insert`] |
//! | `/fx/N/type`, `/fx/N/par/01..64` | FX N | `FX_EFFECT` | `Model { model: FX type number }`, `TARGET_BASE + 0..63` |
//! | `/fx/N/source/{l,r}` (N 1-4) | FX N | `MIX` | `param::ROUTE + 0/1` = node input (`INS` = -1, silence) |
//! | `/headamp/NNN/gain` | input router | `MIX` | `InputRouter::HEADAMP + NNN`, linear gain (X035: applied to the source) |
//! | `/config/chlink/<pair>` | both channels of the pair | `MIX` | `param::LINK_PAIR`, 0/1 (fan-out) |
//! | `/config/linkcfg/dyn` | ch 1-32 | `MIX` | `param::LINK_DYN`, 0/1 (fan-out) |
//! | `/ch/01..08/automix/{group,weight}` | ch 1-8 | `MIX` | `param::AUTOMIX_GROUP` (0 OFF, 1 X, 2 Y), `AUTOMIX_WEIGHT` (dB) ([`crate::mix::automix`]) |
//! | `/config/amixenable/{X,Y}` | ch 1-8 | `MIX` | `param::AUTOMIX_ENABLE + 0/1`, 0/1 (fan-out) |
//!
//! Values are engineering units ([`super::Conv::Eng`]) unless the table says otherwise. Not bound
//! yet (popped and ignored): names/icons/colours, `/config/{aux,fx}link` and the other `linkcfg`
//! fields (parameter mirroring is a control-side store hook, `x32_blocks::assembly::link`),
//! `/config/solo/{exclusive,followsel,followsolo}` (store-side, x32-proto),
//! `/config/tape/autoplay` (USB player track sequencing), `/config/talk/*/latch`, `/ch/09..32/automix` (group is
//! always OFF), routing (`/config/routing`,
//! `/outputs` src/pos: X023 `RoutingControl`), and everything outside the scene (`/-stat`,
//! `/-prefs`, ...).

use super::map::{BindError, ParamMap, ParamMapBuilder};
use super::values::Conv;
use crate::mix::compose::strip_index;
use crate::mix::{MixField, MixNodes};
use crate::routing::nodes::HEADAMPS;
use crate::routing::{InputRouter, OutputRouter};
use crate::strip::{block, param, Slot};
use crate::topology::{
    StripRef, Topology, BUSES, CHANNELS, FX_SLOTS, FX_WITH_RETURNS, LOCAL_OUTS, MATRICES,
};

/// Parameter numbers of the strip slot blocks (`ParamMsg::Set { block: block::slot(s), param }`).
/// Field names are x32-model's; a strip type without a field simply never receives it.
pub mod layout {
    /// [`crate::strip::Slot::Input`]: `/preamp` and `/delay` (X031).
    pub mod input {
        /// dB, -18..18 (ch, aux in).
        pub const TRIM: u16 = 0;
        /// 0/1 (ch, aux in, matrix).
        pub const INVERT: u16 = 1;
        /// Low cut on, 0/1.
        pub const HP_ON: u16 = 2;
        /// Low cut slope, dB/oct (12, 18, 24).
        pub const HP_SLOPE: u16 = 3;
        /// Low cut frequency, Hz.
        pub const HP_FREQ: u16 = 4;
        /// Channel delay on, 0/1.
        pub const DELAY_ON: u16 = 5;
        /// Channel delay, ms.
        pub const DELAY_MS: u16 = 6;

        pub(crate) const PREAMP: &[(&str, u16)] = &[
            ("trim", TRIM),
            ("invert", INVERT),
            ("hpon", HP_ON),
            ("hpslope", HP_SLOPE),
            ("hpf", HP_FREQ),
        ];
        pub(crate) const DELAY: &[(&str, u16)] = &[("on", DELAY_ON), ("time", DELAY_MS)];
    }

    /// [`crate::strip::Slot::Gate`]: `/gate`, `/gate/filter` (X032).
    pub mod gate {
        pub const ON: u16 = 0;
        /// Mode index: EXP2, EXP3, EXP4, GATE, DUCK.
        pub const MODE: u16 = 1;
        /// dB.
        pub const THR: u16 = 2;
        /// dB, 3..60.
        pub const RANGE: u16 = 3;
        /// ms.
        pub const ATTACK: u16 = 4;
        /// ms.
        pub const HOLD: u16 = 5;
        /// ms.
        pub const RELEASE: u16 = 6;
        /// Key source (0 = self, then the X32 source list).
        pub const KEYSRC: u16 = 7;
        pub const FILTER_ON: u16 = 8;
        /// Key filter type index.
        pub const FILTER_TYPE: u16 = 9;
        /// Hz.
        pub const FILTER_FREQ: u16 = 10;

        pub(crate) const MAIN: &[(&str, u16)] = &[
            ("on", ON),
            ("mode", MODE),
            ("thr", THR),
            ("range", RANGE),
            ("attack", ATTACK),
            ("hold", HOLD),
            ("release", RELEASE),
            ("keysrc", KEYSRC),
        ];
        pub(crate) const FILTER: &[(&str, u16)] =
            &[("on", FILTER_ON), ("type", FILTER_TYPE), ("f", FILTER_FREQ)];
    }

    /// [`crate::strip::Slot::Dyn`]: `/dyn`, `/dyn/filter` (X034, X037).
    pub mod dynamics {
        pub const ON: u16 = 0;
        /// 0 = COMP, 1 = EXP.
        pub const MODE: u16 = 1;
        /// 0 = PEAK, 1 = RMS.
        pub const DET: u16 = 2;
        /// 0 = LIN, 1 = LOG.
        pub const ENV: u16 = 3;
        /// dB.
        pub const THR: u16 = 4;
        /// Ratio value (1.1 .. 100).
        pub const RATIO: u16 = 5;
        /// 0..5.
        pub const KNEE: u16 = 6;
        /// Makeup gain, dB.
        pub const MGAIN: u16 = 7;
        /// ms.
        pub const ATTACK: u16 = 8;
        /// ms.
        pub const HOLD: u16 = 9;
        /// ms.
        pub const RELEASE: u16 = 10;
        /// 0 = PRE (EQ), 1 = POST (X035 reorders the chain).
        pub const POS: u16 = 11;
        pub const KEYSRC: u16 = 12;
        /// %.
        pub const MIX: u16 = 13;
        /// Auto time, 0/1.
        pub const AUTO: u16 = 14;
        pub const FILTER_ON: u16 = 16;
        pub const FILTER_TYPE: u16 = 17;
        /// Hz.
        pub const FILTER_FREQ: u16 = 18;

        pub(crate) const MAIN: &[(&str, u16)] = &[
            ("on", ON),
            ("mode", MODE),
            ("det", DET),
            ("env", ENV),
            ("thr", THR),
            ("ratio", RATIO),
            ("knee", KNEE),
            ("mgain", MGAIN),
            ("attack", ATTACK),
            ("hold", HOLD),
            ("release", RELEASE),
            ("pos", POS),
            ("keysrc", KEYSRC),
            ("mix", MIX),
            ("auto", AUTO),
        ];
        pub(crate) const FILTER: &[(&str, u16)] =
            &[("on", FILTER_ON), ("type", FILTER_TYPE), ("f", FILTER_FREQ)];
    }

    /// [`crate::strip::Slot::Eq`]: `/eq` and `/eq/1..6` (X033, X037).
    pub mod eq {
        pub const ON: u16 = 0;
        /// Band `b` (0-based) parameter `k`: `BAND + 4 * b + k`.
        pub const BAND: u16 = 8;
        /// Band type index: LCut, LShv, PEQ, VEQ, HShv, HCut (bus/main/mtx also BU6.. in band 1/6).
        pub const TYPE: u16 = 0;
        /// Hz.
        pub const FREQ: u16 = 1;
        /// dB.
        pub const GAIN: u16 = 2;
        /// Q.
        pub const Q: u16 = 3;

        /// Parameter number of band `b` (0-based) field `k`.
        pub const fn band(b: u16, k: u16) -> u16 {
            BAND + 4 * b + k
        }
    }

    /// [`crate::strip::Slot::Insert`]: `/insert` (X040).
    pub mod insert {
        pub const ON: u16 = 0;
        /// 0 = PRE, 1 = POST.
        pub const POS: u16 = 1;
        /// Index into the insert list (OFF, FX1L, ..., AUX6).
        pub const SEL: u16 = 2;

        pub(crate) const MAIN: &[(&str, u16)] = &[("on", ON), ("pos", POS), ("sel", SEL)];
    }
}

/// x32-model path prefix of a strip (`/ch/01`, `/auxin/03`, `/fxrtn/08`, `/bus/16`, `/main/st`,
/// `/main/m`, `/mtx/06`).
pub fn strip_prefix(s: StripRef) -> String {
    match s {
        StripRef::Ch(i) => format!("/ch/{:02}", i + 1),
        StripRef::AuxIn(i) => format!("/auxin/{:02}", i + 1),
        StripRef::FxRtn(i) => format!("/fxrtn/{:02}", i + 1),
        StripRef::Bus(i) => format!("/bus/{:02}", i + 1),
        StripRef::Main => "/main/st".into(),
        StripRef::Mc => "/main/m".into(),
        StripRef::Mtx(i) => format!("/mtx/{:02}", i + 1),
    }
}

fn all_strips() -> impl Iterator<Item = StripRef> {
    (0..crate::topology::INPUT_STRIPS)
        .map(StripRef::input)
        .chain((0..BUSES as u8).map(StripRef::Bus))
        .chain([StripRef::Main, StripRef::Mc])
        .chain((0..MATRICES as u8).map(StripRef::Mtx))
}

/// Bind every X32 parameter the engine consumes (see the module table) for the console graph
/// `t`. Allocates (control thread).
pub fn bind_console(t: &Topology) -> Result<ParamMap, BindError> {
    let mut b = ParamMapBuilder::new();
    bind_console_into(&mut b, t)?;
    Ok(b.build())
}

/// [`bind_console`] into an existing builder (callers can add their own bindings).
pub fn bind_console_into(b: &mut ParamMapBuilder, t: &Topology) -> Result<(), BindError> {
    b.enable_mix(MixNodes::new(t));
    for s in all_strips() {
        let node = t.strip(s);
        let p = strip_prefix(s);
        // slot blocks
        let input = block::slot(Slot::Input);
        b.bind_fields(&format!("{p}/preamp"), node, input, layout::input::PREAMP)?;
        b.bind_fields(&format!("{p}/delay"), node, input, layout::input::DELAY)?;
        let gate = block::slot(Slot::Gate);
        b.bind_fields(&format!("{p}/gate"), node, gate, layout::gate::MAIN)?;
        b.bind_fields(
            &format!("{p}/gate/filter"),
            node,
            gate,
            layout::gate::FILTER,
        )?;
        let dy = block::slot(Slot::Dyn);
        b.bind_fields(&format!("{p}/dyn"), node, dy, layout::dynamics::MAIN)?;
        b.bind_fields(
            &format!("{p}/dyn/filter"),
            node,
            dy,
            layout::dynamics::FILTER,
        )?;
        let eq = block::slot(Slot::Eq);
        b.bind_fields(&format!("{p}/eq"), node, eq, &[("on", layout::eq::ON)])?;
        for band in 0..6u16 {
            use layout::eq::{band as bp, FREQ, GAIN, Q, TYPE};
            let fields = [
                ("type", bp(band, TYPE)),
                ("f", bp(band, FREQ)),
                ("g", bp(band, GAIN)),
                ("q", bp(band, Q)),
            ];
            b.bind_fields(&format!("{p}/eq/{}", band + 1), node, eq, &fields)?;
        }
        let ins = block::slot(Slot::Insert);
        b.bind_fields(&format!("{p}/insert"), node, ins, layout::insert::MAIN)?;
    }

    bind_mix(b)?;

    // local output delay (X036): /outputs/main/NN/delay -> output router
    for k in 0..LOCAL_OUTS {
        let path = format!("/outputs/main/{:02}/delay", k + 1);
        let fields = [
            ("on", OutputRouter::DELAY_ON + k as u16),
            ("time", OutputRouter::DELAY_MS + k as u16),
        ];
        b.bind_fields(&path, t.output, block::MIX, &fields)?;
    }

    // USB recorder input trim (X065): /config/tape gainL / gainR on the /outputs/rec signal
    for (k, f) in ["gainL", "gainR"].iter().enumerate() {
        b.bind_param(
            &format!("/config/tape/{f}"),
            t.output,
            block::MIX,
            OutputRouter::REC_GAIN + k as u16,
            Conv::DbToGain,
        )?;
    }

    // headamps (X035): gain on the source, in the input router
    for h in 0..HEADAMPS {
        b.bind_param(
            &format!("/headamp/{h:03}/gain"),
            t.input_router,
            block::MIX,
            InputRouter::HEADAMP + h as u16,
            Conv::DbToGain,
        )?;
    }
    // channel stereo links (X035): pair flag to both channels, linkcfg/dyn to all of them
    for pair in 0..CHANNELS / 2 {
        let nodes = [2 * pair, 2 * pair + 1].map(|c| t.strip(StripRef::Ch(c as u8)));
        let targets = nodes.map(|n| (n, block::MIX, param::LINK_PAIR));
        let path = format!("/config/chlink/{}-{}", 2 * pair + 1, 2 * pair + 2);
        b.bind_fanout(&path, &targets, Conv::Eng)?;
    }
    let all: Vec<_> = (0..CHANNELS)
        .map(|c| (t.strip(StripRef::Ch(c as u8)), block::MIX, param::LINK_DYN))
        .collect();
    b.bind_fanout("/config/linkcfg/dyn", &all, Conv::Eng)?;

    // automixer (X03B): ch 1-8 group / weight, group enables fanned out to the 8 channels
    let amix = crate::mix::automix::CHANNELS;
    for c in 0..amix {
        let node = t.strip(StripRef::Ch(c as u8));
        let fields = [
            ("group", param::AUTOMIX_GROUP),
            ("weight", param::AUTOMIX_WEIGHT),
        ];
        b.bind_fields(
            &format!("/ch/{:02}/automix", c + 1),
            node,
            block::MIX,
            &fields,
        )?;
    }
    for (k, g) in ["X", "Y"].iter().enumerate() {
        let targets: Vec<_> = (0..amix)
            .map(|c| {
                let node = t.strip(StripRef::Ch(c as u8));
                (node, block::MIX, param::AUTOMIX_ENABLE + k as u16)
            })
            .collect();
        b.bind_fanout(&format!("/config/amixenable/{g}"), &targets, Conv::Eng)?;
    }

    // FX slots
    for (k, &fx) in t.fx.iter().enumerate().take(FX_SLOTS) {
        b.bind_fx(k + 1, fx, block::FX_EFFECT)?;
        if k < FX_WITH_RETURNS {
            let src = Conv::Affine {
                scale: 1.0,
                offset: -1.0,
            };
            for (side, f) in ["l", "r"].iter().enumerate() {
                b.bind_param(
                    &format!("/fx/{}/source/{f}", k + 1),
                    fx,
                    block::MIX,
                    param::ROUTE + side as u16,
                    src,
                )?;
            }
        }
    }
    Ok(())
}

/// Bind every mix field of the console ([`crate::mix`]): strip fader / on / pan / LR / M/C,
/// DCA and mute-group membership, the 16 input sends and 6 matrix sends, mute groups, DCAs,
/// bus / matrix links and the mono mode.
fn bind_mix(b: &mut ParamMapBuilder) -> Result<(), BindError> {
    use MixField as F;
    let has = |b: &ParamMapBuilder, p: &str| b.has_param(p);
    for s in all_strips() {
        let i = strip_index(s);
        let p = strip_prefix(s);
        b.bind_mix(&format!("{p}/mix/on"), F::On(i), Conv::Eng)?;
        b.bind_mix(&format!("{p}/mix/fader"), F::Fader(i), Conv::DbToGain)?;
        for (f, field, conv) in [
            ("pan", F::Pan(i), Conv::Eng),
            ("st", F::St(i), Conv::Eng),
            ("mono", F::Mono(i), Conv::Eng),
            ("mlevel", F::Mlevel(i), Conv::DbToGain),
        ] {
            let path = format!("{p}/mix/{f}");
            if has(b, &path) {
                b.bind_mix(&path, field, conv)?;
            }
        }
        b.bind_mix(&format!("{p}/grp/dca"), F::Dca(i), Conv::Eng)?;
        b.bind_mix(&format!("{p}/grp/mute"), F::MuteGrp(i), Conv::Eng)?;
        let sends = match s {
            StripRef::Ch(_) | StripRef::AuxIn(_) | StripRef::FxRtn(_) => BUSES,
            StripRef::Bus(_) | StripRef::Main | StripRef::Mc => MATRICES,
            StripRef::Mtx(_) => 0,
        };
        for d in 0..sends as u8 {
            let sp = format!("{p}/mix/{:02}", d + 1);
            b.bind_mix(&format!("{sp}/on"), F::SendOn(i, d), Conv::Eng)?;
            b.bind_mix(&format!("{sp}/level"), F::SendLevel(i, d), Conv::DbToGain)?;
            if d % 2 == 0 {
                b.bind_mix(&format!("{sp}/pan"), F::SendPan(i, d), Conv::Eng)?;
                b.bind_mix(&format!("{sp}/type"), F::SendType(i, d), Conv::Eng)?;
                b.bind_mix(&format!("{sp}/panFollow"), F::SendFollow(i, d), Conv::Eng)?;
            }
        }
    }
    for k in 0..6u8 {
        b.bind_mix(
            &format!("/config/mute/{}", k + 1),
            F::MuteGroup(k),
            Conv::Eng,
        )?;
    }
    for k in 0..8u8 {
        b.bind_mix(&format!("/dca/{}/on", k + 1), F::DcaOn(k), Conv::Eng)?;
        b.bind_mix(
            &format!("/dca/{}/fader", k + 1),
            F::DcaFader(k),
            Conv::DbToGain,
        )?;
    }
    for k in 0..(BUSES / 2) as u8 {
        let path = format!("/config/buslink/{}-{}", 2 * k + 1, 2 * k + 2);
        b.bind_mix(&path, F::BusLink(k), Conv::Eng)?;
    }
    for k in 0..(MATRICES / 2) as u8 {
        let path = format!("/config/mtxlink/{}-{}", 2 * k + 1, 2 * k + 2);
        b.bind_mix(&path, F::MtxLink(k), Conv::Eng)?;
    }
    b.bind_mix("/config/mono/mode", F::MonoMode, Conv::Eng)?;
    b.bind_mix("/config/mono/link", F::MonoLink, Conv::Eng)?;
    bind_monitor(b)
}

/// Bind the solo / monitor / talkback / oscillator fields ([`crate::mix::monitor`], X038).
fn bind_monitor(b: &mut ParamMapBuilder) -> Result<(), BindError> {
    use crate::mix::monitor::SOLO_SWITCHES;
    use crate::mix::MonField as M;
    let mon = |b: &mut ParamMapBuilder, path: &str, f: M, conv: Conv| {
        b.bind_mix(path, MixField::Mon(f), conv)
    };
    for k in 0..SOLO_SWITCHES {
        mon(
            b,
            &format!("/-stat/solosw/{:02}", k + 1),
            M::Solo(k as u8),
            Conv::Eng,
        )?;
    }
    mon(b, "/-stat/keysolo", M::KeySolo, Conv::Eng)?;
    for (f, field, conv) in [
        ("level", M::Level, Conv::DbToGain),
        ("source", M::Source, Conv::Eng),
        ("sourcetrim", M::SourceTrim, Conv::DbToGain),
        ("chmode", M::ChMode, Conv::Eng),
        ("busmode", M::BusMode, Conv::Eng),
        ("dcamode", M::DcaMode, Conv::Eng),
        ("dimatt", M::DimAtt, Conv::DbToGain),
        ("dim", M::Dim, Conv::Eng),
        ("mono", M::Mono, Conv::Eng),
        ("delay", M::Delay, Conv::Eng),
        ("delaytime", M::DelayTime, Conv::Eng),
        ("dimpfl", M::DimPfl, Conv::Eng),
        ("masterctrl", M::MasterCtrl, Conv::Eng),
        ("mute", M::Mute, Conv::Eng),
    ] {
        mon(b, &format!("/config/solo/{f}"), field, conv)?;
    }
    mon(b, "/config/talk/enable", M::TalkEnable, Conv::Eng)?;
    mon(b, "/config/talk/source", M::TalkSource, Conv::Eng)?;
    for (k, ab) in ["A", "B"].iter().enumerate() {
        let k = k as u8;
        let p = format!("/config/talk/{ab}");
        mon(b, &format!("{p}/level"), M::TalkLevel(k), Conv::DbToGain)?;
        mon(b, &format!("{p}/dim"), M::TalkDim(k), Conv::Eng)?;
        mon(b, &format!("{p}/destmap"), M::TalkDest(k), Conv::Eng)?;
        mon(b, &format!("/-stat/talk/{ab}"), M::TalkOn(k), Conv::Eng)?;
    }
    for (f, field, conv) in [
        ("level", M::OscLevel, Conv::DbToGain),
        ("f1", M::OscF1, Conv::Eng),
        ("f2", M::OscF2, Conv::Eng),
        ("fsel", M::OscFsel, Conv::Eng),
        ("type", M::OscType, Conv::Eng),
        ("dest", M::OscDest, Conv::Eng),
    ] {
        mon(b, &format!("/config/osc/{f}"), field, conv)?;
    }
    mon(b, "/-stat/osc/on", M::OscOn, Conv::Eng)
}
