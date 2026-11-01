//! Reference A/B player (X056): cost of one 64-frame block on the RT side, reference on
//! (crossfaded steady state) at the session rate and at a mismatched rate (interpolated).

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_hostio::{Clip, ReferenceControl};

fn reference(c: &mut Criterion) {
    let con = Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 0,
            rt_workers: false,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    })
    .unwrap();
    let mon = [0.1f32; 64];
    let mut g = c.benchmark_group("reference");
    for (name, rate) in [("same_rate", 48_000), ("44k1_clip", 44_100)] {
        let mut ctl = ReferenceControl::new();
        ctl.load(Clip::new(vec![0.2; 480_000], vec![-0.2; 480_000], rate));
        ctl.set_on(true);
        let mut p = ctl.deck().player(con.topology(), 48_000, 64);
        g.bench_function(format!("{name}_64"), |b| {
            b.iter(|| {
                let (l, r) = p.render(64, &|_| &mon[..]).unwrap();
                black_box(l[0] + r[63])
            })
        });
    }
    g.finish();
}

criterion_group!(benches, reference);
criterion_main!(benches);
