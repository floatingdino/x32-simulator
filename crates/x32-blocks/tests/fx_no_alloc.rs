//! X040: zero heap allocations on the RT path of the FX rack through the live pipeline: type
//! switches in every slot (stereo, dual, stub, the switch fades), parameter bursts, insert claims
//! moving between strips (inline, deferred, main LR), send sources, the GEQ RTA feed and meters,
//! over 3000 console cycles with parked workers.

use std::sync::Arc;
use std::time::Duration;

use x32_blocks::assembly::build_console_fx;
use x32_blocks::fx::harness::{count_allocs, counting_installed, CountingAlloc};
use x32_engine::meters::LevelBank;
use x32_engine::rta::{src, RtaSel};
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_model::ORIGIN_LOCAL;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn fx_rack_cycles_do_not_allocate() {
    assert!(counting_installed());
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 4,
        ..ConsoleConfig::default()
    };
    let (mut c, _keys, rack) = build_console_fx(cfg).unwrap();
    let st = x32_model::power_on();
    c.attach_store(&st).unwrap();
    let bank = Arc::new(LevelBank::new());
    c.set_meters(bank.clone());
    rack.attach_meters(bank.clone());
    let mut rx = c.telemetry_rx().unwrap();
    let line = |l: &str| {
        st.apply_line(l, ORIGIN_LOCAL)
            .unwrap_or_else(|e| panic!("{l}: {e}"));
    };
    for l in [
        "/ch/01/mix/01 ON +0.0",
        "/bus/01/mix ON +0.0 OFF +0 OFF -oo",
        "/fx/1/source MIX1 MIX1",
        "/fx/2/source MIX1 M/C",
    ] {
        line(l);
    }
    // the bursts: (type lines, insert lines) applied on the control side between cycles
    let types = [
        [
            "/fx/1 GEQ",
            "/fx/2 GEQ2",
            "/fx/5 GEQ2",
            "/fx/6 GEQ",
            "/fx/7 LIM",
            "/fx/8 GEQ",
        ],
        [
            "/fx/1 HALL",
            "/fx/2 GEQ",
            "/fx/5 GEQ",
            "/fx/6 GEQ2",
            "/fx/7 GEQ",
            "/fx/8 FAC1M",
        ],
        [
            "/fx/1 GEQ2",
            "/fx/2 DLY",
            "/fx/5 DES2",
            "/fx/6 LIM",
            "/fx/7 GEQ2",
            "/fx/8 GEQ2",
        ],
    ];
    let inserts = [
        [
            "/ch/01/insert ON POST FX5L",
            "/ch/02/insert ON PRE FX5R",
            "/ch/03/insert ON POST FX6L",
            "/ch/04/insert ON POST FX6R",
            "/main/st/insert ON POST FX7L",
            "/bus/03/insert ON POST FX8L",
            "/mtx/01/insert ON POST FX8R",
            "/ch/05/insert ON POST FX2L",
        ],
        [
            "/ch/01/insert OFF POST FX5L",
            "/ch/02/insert ON POST FX6L",
            "/ch/03/insert ON POST FX5L",
            "/ch/04/insert ON POST OFF",
            "/main/st/insert ON POST FX8L",
            "/bus/03/insert ON PRE FX7R",
            "/mtx/01/insert OFF POST FX7L",
            "/ch/05/insert ON POST OFF",
        ],
    ];
    let mut sel = 0u16;
    let mut n_allocs = 0;
    let mut src_l = 0.1f32;
    for cy in 0..3000usize {
        if cy % 50 == 0 {
            for l in types[(cy / 50) % 3] {
                line(l);
            }
        }
        if cy % 70 == 0 {
            for l in inserts[(cy / 70) % 2] {
                line(l);
            }
        }
        if cy % 13 == 0 {
            let lv = -15.0 + (cy % 31) as f32;
            // (positions outside the running type's range are rejected by the store: ignored)
            let _ = st.apply_line(&format!("/fx/5/par/{:02} {lv:.1}", 1 + cy % 64), 0);
            let _ = st.apply_line(&format!("/fx/6/par/{:02} {lv:.1}", 1 + cy % 32), 0);
        }
        if cy % 200 == 0 {
            // cycle through the GEQ RTA sources (halves and stereo, PRE / POST)
            let s = [
                src::GEQ + 8,
                src::GEQ + 9,
                src::GEQ_STEREO + 5,
                src::GEQ_STEREO,
            ][(sel % 4) as usize];
            bank.rta().request(RtaSel::new(s, sel % 2 == 1));
            sel += 1;
        }
        src_l = -src_l;
        n_allocs += count_allocs(|| {
            c.cycle(
                |ch, b| {
                    b.fill(if ch < 8 {
                        src_l * (ch + 1) as f32 * 0.1
                    } else {
                        0.0
                    })
                },
                |_, _| {},
            );
        });
        while rx.pop().is_some() {}
        if cy % 100 == 0 {
            std::thread::sleep(Duration::from_millis(1)); // let the workers park
        }
    }
    assert_eq!(n_allocs, 0, "allocations on the RT path");
    // the rack really ran the slots
    assert!(rack.current_type(4).is_some());
}
