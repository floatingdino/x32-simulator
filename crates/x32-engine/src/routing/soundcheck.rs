//! Virtual soundcheck (X025): play a multitrack recorded from this console's card outputs back
//! into the channels it was recorded from, without touching the scene's routing parameters.
//!
//! A scene saved at a show is usually in `REC` mode (`/config/routing REC`): the channels hear
//! the stage box (e.g. `fixtures/Rivers.scn`: AES50-B) and the card outputs carry what was
//! recorded. A DAW playing the tracks into card in 1-32 is therefore not heard. The console's
//! own answer is the `PLAY` block set, but that only lands track *N* on the right channel when
//! the scene's `PLAY` blocks mirror its card-out patch.
//!
//! Rule (applied by [`RoutingControl`](super::RoutingControl) on top of the resolved table when
//! the mode is on):
//!
//! 1. **Record map.** For every card out *N* (1-32) resolve what it carried with the scene's
//!    `/config/routing/CARD` blocks, following `UIN` entries through `/config/userrout/in` and
//!    `UOUT` entries through `/config/userrout/out`. When that is a raw input (local, AES50-A/B,
//!    aux jack, talkback; not a mix output, not card in itself), track *N* is that input. The
//!    first card out wins when one input was recorded twice.
//! 2. **Remap.** While `/config/routing` is `REC`, every input strip (ch 1-32, aux in 1-8)
//!    whose live source resolves to a recorded raw input reads card in *N* instead. Strips
//!    whose source was not recorded (aux jacks, USB player, ...) keep their live source.
//! 3. **`PLAY` is the user's choice.** While `/config/routing` is `PLAY` the console's `PLAY`
//!    blocks apply unchanged, exactly as on hardware (so toggling the switch from X32-Edit is
//!    still audible when the two differ).
//! 4. Outputs are never remapped (card outs keep carrying the live inputs, as on the console,
//!    so the DAW never records its own playback by accident), and nothing is written to the
//!    parameter store: the scene saves with its own routing.

use crate::topology::{CARD_CHANNELS, CHANNELS};

use super::addr::{
    aux_block, input_block, output_block, strip_source, user_out, Phys, Sig, StripSrc,
};
use super::table::{RoutSwitch, RoutingConfig, RoutingTable, ROUTED_INPUTS};

/// What card out `k` (`0..32`) carried as a raw input, if anything.
fn card_out_input(cfg: &RoutingConfig, k: usize) -> Option<Phys> {
    let sig = output_block(cfg.card[k / 8])[k % 8];
    let sig = match sig {
        Sig::UserOut(j) => user_out(*cfg.user_out.get(j as usize)?),
        s => s,
    };
    match cfg.to_phys(sig)? {
        Phys::Card(_) => None,
        p => Some(p),
    }
}

/// Per card out 1-32 (index 0..32): the raw input it recorded (rule 1).
pub fn recorded_inputs(cfg: &RoutingConfig) -> [Option<Phys>; CARD_CHANNELS] {
    std::array::from_fn(|k| card_out_input(cfg, k))
}

/// The raw input strip `i` (`0..ROUTED_INPUTS`) hears with the `REC` blocks, if it is one.
fn live_input(cfg: &RoutingConfig, i: usize) -> Option<Phys> {
    let v = if i < CHANNELS {
        cfg.ch_source[i]
    } else {
        cfg.aux_source[i - CHANNELS]
    };
    let set = &cfg.rec;
    match strip_source(v) {
        StripSrc::In(k) => {
            let k = k as usize;
            cfg.to_phys(input_block(set.blocks[k / 8])[k % 8])
        }
        StripSrc::Aux(k) => cfg.to_phys(aux_block(set.aux)[k as usize]),
        StripSrc::Usb(s) => Some(Phys::Usb(s)),
        _ => None,
    }
}

/// Per input strip (ch 1-32, aux in 1-8): the card in `0..32` it plays from in virtual
/// soundcheck (rules 1-2), regardless of the `REC`/`PLAY` switch.
pub fn track_map(cfg: &RoutingConfig) -> [Option<u8>; ROUTED_INPUTS] {
    let rec = recorded_inputs(cfg);
    std::array::from_fn(|i| {
        let p = live_input(cfg, i)?;
        rec.iter().position(|&r| r == Some(p)).map(|n| n as u8)
    })
}

/// Apply virtual soundcheck to `table` (resolved from `cfg`). Returns how many input strips
/// read a card input because of it (0 in `PLAY` mode, rule 3).
pub fn apply(cfg: &RoutingConfig, table: &mut RoutingTable) -> usize {
    if cfg.switch == RoutSwitch::Play {
        return 0;
    }
    let mut n = 0;
    for (i, t) in track_map(cfg).into_iter().enumerate() {
        if let Some(k) = t {
            table.inputs[i] = Phys::Card(k).external() as u16;
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::{self, Placeholders, EXT_CARD_IN};

    #[test]
    fn non_identity_patch_maps_track_to_source_channel() {
        let (_, topo) = topology::build(16, 48_000.0, &mut Placeholders).unwrap();
        let mut c = RoutingConfig::default();
        // ch 1 <- In 01 <- local 1 (AN1-8); ch 2 <- In 02 <- local 2; ch 3 OFF
        c.ch_source[0] = 1;
        c.ch_source[1] = 2;
        // card out 1-8 <- UIN1-8 (user in 1 = local 2, user in 2 = local 1): swapped tracks
        let uin = (0u8..40)
            .find(|&e| output_block(e)[0] == Sig::UserIn(0))
            .unwrap();
        c.card[0] = uin;
        c.user_in[0] = 2;
        c.user_in[1] = 1;
        assert_eq!(recorded_inputs(&c)[0], Some(Phys::Local(1)));
        assert_eq!(recorded_inputs(&c)[1], Some(Phys::Local(0)));
        let mut t = RoutingTable::resolve(&c, &topo);
        assert_eq!(apply(&c, &mut t), 2);
        assert_eq!(t.inputs[0] as usize, EXT_CARD_IN + 1, "ch 1 hears track 2");
        assert_eq!(t.inputs[1] as usize, EXT_CARD_IN, "ch 2 hears track 1");
        assert_eq!(t.inputs[2], super::super::table::NONE);
        // PLAY: the console's own PLAY blocks, untouched
        c.switch = RoutSwitch::Play;
        let mut t = RoutingTable::resolve(&c, &topo);
        let before = t.clone();
        assert_eq!(apply(&c, &mut t), 0);
        assert_eq!(t, before);
        // track_map ignores the switch
        assert_eq!(track_map(&c)[0], Some(1));
    }

    #[test]
    fn mix_outputs_and_card_loops_are_not_tracks() {
        let mut c = RoutingConfig::default();
        let out1 = (0u8..40)
            .find(|&e| matches!(output_block(e)[0], Sig::Out(_)))
            .unwrap();
        let card = (0u8..40)
            .find(|&e| output_block(e)[0] == Sig::Phys(Phys::Card(0)))
            .unwrap();
        c.card = [out1, card, 0, 0];
        let r = recorded_inputs(&c);
        assert!(r[..16].iter().all(Option::is_none), "{r:?}");
        assert_eq!(r[16], Some(Phys::Local(0)));
    }
}
