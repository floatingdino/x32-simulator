//! X037: `/outputs/main/NN/delay` follows the output signal wherever it is patched: the local XLR
//! out carrying it and every AES50 / card copy (`OUT1-8`-style routing blocks, user patch), while
//! a local XLR out carrying something else (an input patched straight through, aux / monitor) is
//! not delayed.

use std::time::Duration;

use x32_engine::graph::Port;
use x32_engine::routing::RoutingControl;
use x32_engine::topology::{OUT_AES50A, OUT_CARD, OUT_LOCAL};
use x32_engine::{Console, ConsoleConfig, EngineConfig};

#[test]
fn output_delay_follows_routed_copies() {
    let st = x32_model::power_on();
    let mut c = Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        ..Default::default()
    })
    .unwrap();
    c.attach_store(&st).unwrap();
    let t = c.topology().clone();
    let mut rc = RoutingControl::new(t.clone(), c.take_routing().unwrap());
    for l in [
        // ch 1 <- card 1; output 1 = ch 1 direct out IN/LC, 1 ms delay; output 2 undelayed
        "/config/routing PLAY",
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
        "/outputs/main/01 26 IN/LC OFF",
        "/outputs/main/02 26 IN/LC OFF",
        "/outputs/main/01/delay ON 1.0",
        // local XLR 1-4 = OUT1-4, 5-8 = AUX/CR (no output 1 there)
        "/config/routing/OUT OUT1-4 AUX/CR OUT9-12 OUT13-16",
        // card out 1-8 = OUT1-8, AES50-A 9-16 = OUT1-8
        "/config/routing/CARD OUT1-8 OUT9-16 OUT1-8 OUT9-16",
        "/config/routing/AES50A OUT9-16 OUT1-8 OUT1-8 OUT9-16 P161-8 P169-16",
    ] {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    rc.refresh(&st);
    let blk = c.block();
    let outs = [
        OUT_LOCAL,
        OUT_CARD,
        OUT_CARD + 16,
        OUT_AES50A + 8,
        OUT_LOCAL + 1,
        OUT_CARD + 1,
    ];
    let mut y = vec![Vec::new(); outs.len()];
    for n in 0..4 {
        // an impulse at the start of block 2
        c.cycle(
            |ch, b| {
                b.fill(0.0);
                if ch == 0 && n == 2 {
                    b[0] = 1.0;
                }
            },
            |_, _| {},
        );
        for (k, &o) in outs.iter().enumerate() {
            y[k].extend_from_slice(c.port(Port::node(t.output, o as u32)));
        }
    }
    let at = |y: &[f32]| y.iter().position(|&v| v != 0.0);
    for (k, o) in outs.iter().enumerate() {
        let want = if k < 4 { 2 * blk + 48 } else { 2 * blk };
        assert_eq!(at(&y[k]), Some(want), "output {o}");
    }
    assert_eq!(y[1], y[0], "card copy of output 1 = local out 1");
}
