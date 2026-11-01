//! The X32 console's bindings: which x32-model parameter reaches which graph node, block and
//! parameter number ([`bind_console`]), and the parameter numbering of every strip slot block
//! ([`layout`]) that the DSP tasks (X031-X037, X040) implement `StripBlock::set_param` against.
//!
//! | store parameters | node | block | delivered as |
//! |---|---|---|---|
//! | `<strip>/mix/fader` | strip | `MIX` | `param::FADER`, linear gain (`-oo` = 0) |
//! | `<strip>/mix/on` | strip | `MIX` | `param::MUTE`, 1 = muted |
//! | `<strip>/mix/pan` | strip | `MIX` | `param::PAN`, `-1..1` |
//! | `<input>/mix/NN/{on,level,type}` | bus NN | `MIX` | send group: `SEND + bus_send(strip, tap)` gain |
//! | `<input\|bus>/mix/{st}` | main | `MIX` | send group: LR assign (pan L/R taps, unity) |
//! | `<input\|bus>/mix/{mono,mlevel}` | M/C | `MIX` | send group: mono assign at `mlevel` |
//! | `/bus/NN/mix/MM`, `/main/{st,m}/mix/MM` | matrix MM | `MIX` | send group: matrix send (tap = `type`) |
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
//!
//! Values are engineering units ([`super::Conv::Eng`]) unless the table says otherwise. Not bound
//! yet (popped and ignored): names/icons/colours, send `pan`/`panFollow` (X036: linked busses),
//! `/config/{aux,fx,bus,mtx}link` and the other `linkcfg` fields (parameter mirroring is a
//! control-side store hook, `x32_blocks::assembly::link`), `/config/mono` LCR, `grp` DCA/mute-group bits, `/dca/*`, `/config/mute`
//! (X038), `automix` (X03B), routing (`/config/routing`, `/outputs`, `/headamp`: X023/X031), and
//! everything outside the scene (`/-stat`, `/-prefs`, ...).

use super::map::{BindError, ParamMap, ParamMapBuilder, SendPart};
use super::values::Conv;
use crate::strip::{block, param, tap, Slot};
use crate::routing::nodes::HEADAMPS;
use crate::routing::InputRouter;
use crate::topology::{
    StripRef, Topology, BUSES, CHANNELS, FX_SLOTS, FX_WITH_RETURNS, MATRICES,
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
    let pan = Conv::Affine {
        scale: 0.01,
        offset: 0.0,
    };
    for s in all_strips() {
        let node = t.strip(s);
        let p = strip_prefix(s);
        // fader / mute / pan
        b.bind_param(
            &format!("{p}/mix/fader"),
            node,
            block::MIX,
            param::FADER,
            Conv::DbToGain,
        )?;
        b.bind_param(
            &format!("{p}/mix/on"),
            node,
            block::MIX,
            param::MUTE,
            Conv::Invert,
        )?;
        if b.has_param(&format!("{p}/mix/pan")) {
            b.bind_param(&format!("{p}/mix/pan"), node, block::MIX, param::PAN, pan)?;
        }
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

    // input strips: bus sends, LR and mono assign
    for i in 0..crate::topology::INPUT_STRIPS {
        let p = strip_prefix(StripRef::input(i));
        for bus in 0..BUSES {
            let grp = if bus % 2 == 0 { tap::L } else { tap::R };
            let ins: Vec<[u16; 1]> = [tap::IN, tap::PRE_EQ, tap::POST_EQ, tap::PRE, tap::POST, grp]
                .iter()
                .map(|&tp| [Topology::bus_send(i, tp)])
                .collect();
            let refs: Vec<&[u16]> = ins.iter().map(|x| &x[..]).collect();
            b.send_group(t.buses[bus], &refs, 1.0);
        }
        let first = b.num_send_groups() as u32 - BUSES as u32;
        for bus in 0..BUSES {
            let g = first + bus as u32;
            let sp = format!("{p}/mix/{:02}", bus + 1);
            b.bind_send(&format!("{sp}/on"), g, SendPart::On)?;
            b.bind_send(&format!("{sp}/level"), g, SendPart::Level)?;
            if bus % 2 == 0 {
                b.bind_send(&format!("{sp}/type"), g, SendPart::Type { pair: true })?;
            }
        }
        let (l, r) = Topology::main_send_strip(i);
        let g = b.send_group(t.main, &[&[l, r]], 1.0);
        b.bind_send(&format!("{p}/mix/st"), g, SendPart::On)?;
        let g = b.send_group(t.mc, &[&[Topology::mc_send_strip(i)]], 1.0);
        b.bind_send(&format!("{p}/mix/mono"), g, SendPart::On)?;
        b.bind_send(&format!("{p}/mix/mlevel"), g, SendPart::Level)?;
    }

    // busses: LR / mono assign, matrix sends
    let taps = [tap::IN, tap::PRE_EQ, tap::POST_EQ, tap::PRE, tap::POST];
    for bus in 0..BUSES {
        let p = strip_prefix(StripRef::Bus(bus as u8));
        let (l, r) = Topology::main_send_bus(bus);
        let g = b.send_group(t.main, &[&[l, r]], 1.0);
        b.bind_send(&format!("{p}/mix/st"), g, SendPart::On)?;
        let g = b.send_group(t.mc, &[&[Topology::mc_send_bus(bus)]], 1.0);
        b.bind_send(&format!("{p}/mix/mono"), g, SendPart::On)?;
        b.bind_send(&format!("{p}/mix/mlevel"), g, SendPart::Level)?;
        let ins: Vec<[u16; 1]> = taps
            .iter()
            .map(|&tp| [Topology::mtx_send_bus(bus, tp)])
            .collect();
        let refs: Vec<&[u16]> = ins.iter().map(|x| &x[..]).collect();
        matrix_sends(b, t, &p, &refs, 1.0)?;
    }
    // main LR -> matrices (stereo into mono: L + R at 0.5 each until X036 decides the law)
    let ins: Vec<[u16; 2]> = taps
        .iter()
        .map(|&tp| {
            [
                Topology::mtx_send_main(tp, 0),
                Topology::mtx_send_main(tp, 1),
            ]
        })
        .collect();
    let refs: Vec<&[u16]> = ins.iter().map(|x| &x[..]).collect();
    matrix_sends(b, t, "/main/st", &refs, 0.5)?;
    let ins: Vec<[u16; 1]> = taps.iter().map(|&tp| [Topology::mtx_send_mc(tp)]).collect();
    let refs: Vec<&[u16]> = ins.iter().map(|x| &x[..]).collect();
    matrix_sends(b, t, "/main/m", &refs, 1.0)?;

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

    // FX slots
    for k in 0..FX_SLOTS {
        b.bind_fx(k + 1, t.fx[k], block::FX_EFFECT)?;
        if k < FX_WITH_RETURNS {
            let src = Conv::Affine {
                scale: 1.0,
                offset: -1.0,
            };
            for (side, f) in ["l", "r"].iter().enumerate() {
                b.bind_param(
                    &format!("/fx/{}/source/{f}", k + 1),
                    t.fx[k],
                    block::MIX,
                    param::ROUTE + side as u16,
                    src,
                )?;
            }
        }
    }
    Ok(())
}

/// Sends `<prefix>/mix/01..06` into the six matrices (odd sends carry the pair's `type`).
fn matrix_sends(
    b: &mut ParamMapBuilder,
    t: &Topology,
    prefix: &str,
    inputs: &[&[u16]],
    scale: f32,
) -> Result<(), BindError> {
    let first = b.num_send_groups() as u32;
    for m in 0..MATRICES {
        b.send_group(t.matrices[m], inputs, scale);
    }
    for m in 0..MATRICES {
        let g = first + m as u32;
        let sp = format!("{prefix}/mix/{:02}", m + 1);
        b.bind_send(&format!("{sp}/on"), g, SendPart::On)?;
        b.bind_send(&format!("{sp}/level"), g, SendPart::Level)?;
        if m % 2 == 0 {
            b.bind_send(&format!("{sp}/type"), g, SendPart::Type { pair: true })?;
        }
    }
    Ok(())
}
